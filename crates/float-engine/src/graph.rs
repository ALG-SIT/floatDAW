//! v3 §5 Phase 0 Track(ClipPlayer→Gain/Pan→Mute/Solo)→Master graph compiler.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{
    AtomicBool, AtomicI64, AtomicU8, AtomicU16, AtomicU32, AtomicU64, Ordering,
};
use std::sync::{Arc, Mutex};

use float_clap_host_adapter::{
    RetainedClapChain, RetainedClapSpec, RetainedMidiEvent, RetainedMidiMessage, RetainedNoteEvent,
    RetainedParameterEvent,
};
use float_core::{
    AutomationLaneState, AutomationTarget, BeatTick, ClipContent, ClipExtent, ClipPlacement,
    CurveShape, DurationValue, Fade, FadeCurve, InstanceId, MediaId, MeterMap, MidiEventKind,
    PluginBusPort, Project, SampleTime, StretchMode, TICKS_PER_QUARTER, TempoMap, TimeSignature,
    TrackId, TrackKind,
};
use float_media::{MediaBuffer, MediaCursor};
use float_plugin::RtPluginProcessor;
use float_plugin_sandbox::{
    PluginHealth, SandboxBusRole, SandboxGainChain, SandboxParameterEvent, SandboxTransportInfo,
    TRANSPORT_FLAG_CYCLING, TRANSPORT_FLAG_PLAYING, TRANSPORT_FLAG_RECORDING, TRANSPORT_FLAG_VALID,
};
use thiserror::Error;

use crate::{AutomationWrite, BlockEvent, RtEvent, RtTrackParameter};
use crate::{
    GainReductionSnapshot, InstanceMeterSnapshot, MasterMeterSnapshot, MasterSpectrumSnapshot,
};

const MAX_HOSTED_BLOCK_FRAMES: usize = 4_096;
const MAX_PLUGIN_BUS_BUFFER_FRAMES: usize = 4_096;
const MAX_HOSTED_EVENTS: usize = 4_096;
const MAX_CONCURRENT_PLUGIN_STARTS: usize = 4;
const MIDI_SYNTH_GAIN: f32 = 0.12;
const MIX_RAMP_MILLISECONDS: u32 = 15;
const EFFECT_RAMP_MILLISECONDS: u32 = 30;
const TIMELINE_MIDI_NOTE_STATES: usize = 16 * 128;
const STOP_RELEASE_EVENT_BUDGET: usize = 1_024;
/// Deterministic multi-bus sandbox tenant used by routing regression tests.
const MULTIBUS_TEST_PLUGIN_ID: &str = "dev.floatdaw.sandbox-multibus-test";

/// Live plug-in state captured successfully, with instances whose state was unavailable.
pub(crate) struct ExternalPluginStateCapture {
    pub(crate) states: Vec<(InstanceId, Vec<u8>)>,
    pub(crate) failed_instances: Vec<InstanceId>,
    pub(crate) sandbox_boundaries: Vec<CapturedSandboxBoundary>,
}

/// Whether an enabled send taps this track before its fader and mute, or
/// routes a plug-in output bus elsewhere. Such a route keeps reaching its
/// destination when the track is muted or silenced by another track's solo.
pub fn track_has_pre_fader_route(project: &Project, track: TrackId) -> bool {
    project.mixer().sends().iter().any(|send| {
        send.source == track && send.enabled && (send.pre_fader || send.source_output.is_some())
    })
}

/// Whether a track's processing reaches the master mix through its direct
/// output or an enabled send, following the graph's mute and solo rules.
pub fn track_reaches_output(project: &Project, track: &float_core::Track) -> bool {
    track_reaches_output_target(project, track, None)
}

/// Whether a track contributes to the selected master input and Master processing.
///
/// A bus stem takes only the selected bus return. Pre-fader sends and plug-in
/// output buses bypass source mute/solo, but every subsequent route still has
/// to reach that return. The Master chain always processes the selected return.
pub fn track_reaches_output_target(
    project: &Project,
    track: &float_core::Track,
    master_sum_target: Option<TrackId>,
) -> bool {
    let any_solo = project
        .tracks()
        .iter()
        .any(|other| matches!(other.kind(), TrackKind::Audio | TrackKind::Midi) && other.solo());
    let output_enabled = |track: &float_core::Track| {
        !(track.mute()
            || any_solo
                && matches!(track.kind(), TrackKind::Audio | TrackKind::Midi)
                && !track.solo())
    };
    if project
        .tracks()
        .iter()
        .any(|track| track.kind() == TrackKind::Master && track.mute())
    {
        return false;
    }
    if track.kind() == TrackKind::Master {
        return true;
    }
    let mut pending = vec![track.id()];
    let mut visited = Vec::new();
    while let Some(id) = pending.pop() {
        if visited.contains(&id) {
            continue;
        }
        visited.push(id);
        let Some(source) = project.track(id) else {
            continue;
        };
        let direct = output_enabled(source);
        if direct && master_sum_target.is_none_or(|target| target == id) {
            return true;
        }
        for send in project.mixer().sends() {
            if send.source != id
                || !send.enabled
                || !(direct || send.pre_fader || send.source_output.is_some())
            {
                continue;
            }
            let Some(destination) = project.track(send.destination) else {
                continue;
            };
            // Ordinary sends feed only buses. Plug-in input routes also feed
            // Audio/MIDI chains; a plug-in output itself bypasses source mix.
            if matches!(
                source.kind(),
                TrackKind::Audio | TrackKind::Midi | TrackKind::Bus
            ) && (destination.kind() == TrackKind::Bus
                || (send.destination_input.is_some()
                    && matches!(destination.kind(), TrackKind::Audio | TrackKind::Midi)))
            {
                pending.push(destination.id());
            }
        }
    }
    false
}

pub(crate) struct CapturedSandboxBoundary {
    pub(crate) instance: InstanceId,
    pub(crate) chain: Arc<SandboxGainChain>,
    pub(crate) token: float_plugin_sandbox::SandboxEditorCaptureToken,
}

enum PluginPreloadKind {
    Vst3 {
        bundle: PathBuf,
        class_id: Option<String>,
    },
    Au(String),
}

struct PluginPreloadTask {
    instance: InstanceId,
    kind: PluginPreloadKind,
}

fn preload_foreign_processors(
    compiler: &GraphCompiler,
    project: &Project,
    pool: &BuiltinProcessorPool,
    block_frames: usize,
) -> HashMap<InstanceId, Result<Arc<SandboxGainChain>, String>> {
    let mut tasks = VecDeque::new();
    for track in project.tracks() {
        for effect in track.chain() {
            if compiler
                .disabled_backends
                .contains(effect.plugin_id().backend)
                || compiler.disabled_plugins.contains(&format!(
                    "{}:{}",
                    match effect.plugin_id().backend {
                        float_core::PluginBackendKind::BuiltIn => "builtin",
                        float_core::PluginBackendKind::Clap => "clap",
                        float_core::PluginBackendKind::Vst3 => "vst3",
                        float_core::PluginBackendKind::Au => "au",
                    },
                    effect.plugin_id().id
                ))
                || pool
                    .adopt_foreign(effect, project.meta().sample_rate(), block_frames)
                    .is_some()
            {
                continue;
            }
            let kind = match effect.plugin_id().backend {
                float_core::PluginBackendKind::Vst3
                    if effect.plugin_id().id != "dev.floatdaw.sandbox-gain-test"
                        && effect.plugin_id().id != "dev.floatdaw.sandbox-gain"
                        && effect.plugin_id().id != MULTIBUS_TEST_PLUGIN_ID =>
                {
                    let Some(target) = float_plugin::resolve_vst3_target(&effect.plugin_id().id)
                    else {
                        continue;
                    };
                    PluginPreloadKind::Vst3 {
                        bundle: target.bundle,
                        class_id: target.class_id,
                    }
                }
                float_core::PluginBackendKind::Au => {
                    PluginPreloadKind::Au(effect.plugin_id().id.clone())
                }
                _ => continue,
            };
            tasks.push_back(PluginPreloadTask {
                instance: effect.id(),
                kind,
            });
        }
    }
    if tasks.is_empty() {
        return HashMap::new();
    }

    let workers = tasks.len().min(MAX_CONCURRENT_PLUGIN_STARTS);
    let tasks = Mutex::new(tasks);
    let results = Mutex::new(HashMap::with_capacity(workers));
    let sample_rate = f64::from(project.meta().sample_rate());
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                loop {
                    let task = tasks.lock().expect("plugin preload task lock").pop_front();
                    let Some(task) = task else {
                        break;
                    };
                    let result = match task.kind {
                        PluginPreloadKind::Vst3 { bundle, class_id } => {
                            let options = float_plugin_sandbox::SandboxPrepareOptions {
                                sample_rate,
                                max_block_frames: float_plugin_sandbox::MAX_SANDBOX_BLOCK_FRAMES,
                                vst3_process_mode: compiler.vst3_process_mode,
                                offline_rendering: compiler.offline_rendering,
                                ..Default::default()
                            };
                            SandboxGainChain::new_vst3_with_options(
                                bundle,
                                class_id.as_deref(),
                                options,
                            )
                        }
                        PluginPreloadKind::Au(component_id) => {
                            let options = float_plugin_sandbox::SandboxPrepareOptions {
                                sample_rate,
                                max_block_frames: float_plugin_sandbox::MAX_SANDBOX_BLOCK_FRAMES,
                                offline_rendering: compiler.offline_rendering,
                                ..Default::default()
                            };
                            SandboxGainChain::new_au_with_options(&component_id, options)
                        }
                    }
                    .map(Arc::new)
                    .map_err(|error| error.to_string());
                    results
                        .lock()
                        .expect("plugin preload results lock")
                        .insert(task.instance, result);
                }
            });
        }
    });
    results
        .into_inner()
        .expect("plugin preload results lock poisoned")
}

/// Service-owned project media buffers available to `GraphCompiler`.
pub type PlaybackMedia = HashMap<MediaId, MediaBuffer>;

/// Semantic role of a negotiated plug-in bus.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PluginBusRole {
    /// Primary program input or output.
    Main,
    /// Auxiliary sidechain input.
    Sidechain,
    /// Auxiliary output.
    Auxiliary,
}

/// One negotiated audio bus exposed by a plugin adapter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginBusInfo {
    /// Zero-based bus index.
    pub index: u32,
    /// Number of channels; only mono and stereo are currently supported.
    pub channels: u32,
    /// Adapter-provided display name.
    pub name: String,
    /// Semantic role reported by the adapter.
    pub role: PluginBusRole,
    /// Whether this bus is active in the negotiated layout.
    pub active: bool,
    /// Whether this is the main bus.
    pub is_main: bool,
    /// Whether this is a sidechain input.
    pub is_sidechain: bool,
    /// Whether the adapter accepts mono for this bus.
    pub supports_mono: bool,
    /// Whether the adapter accepts stereo for this bus.
    pub supports_stereo: bool,
}

/// Non-RT plugin bus layout supplied by the adapter during graph compilation.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PluginBusDescriptor {
    /// Input buses, including sidechain inputs.
    pub inputs: Vec<PluginBusInfo>,
    /// Output buses, including auxiliary outputs.
    pub outputs: Vec<PluginBusInfo>,
    /// Reported plugin latency used by path planning.
    pub latency_samples: u32,
}

/// Explicit channel adaptation selected by the graph planner.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PluginBusChannelMode {
    /// Source and destination have the same channel count.
    Native,
    /// Mono source is duplicated to a stereo destination.
    MonoToStereo,
    /// Stereo source is downmixed to a mono destination.
    StereoToMono,
}

/// One validated, pre-RT bus binding plan.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginBusRoutePlan {
    /// Source track and output endpoint.
    pub source: TrackId,
    /// Destination track and input endpoint.
    pub destination: TrackId,
    /// Optional source output endpoint. `None` means the track's main output.
    pub source_output: Option<PluginBusPort>,
    /// Optional destination input endpoint. `None` means the track's main input.
    pub destination_input: Option<PluginBusPort>,
    /// Explicit channel conversion required by this route.
    pub channel_mode: PluginBusChannelMode,
    /// Combined source and destination plugin latency for PDC planning.
    pub path_latency_samples: u32,
}

/// Compile-time allocation request for one plugin bus route buffer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PluginBusRouteBufferConfig {
    /// Maximum frames processed by one RT block.
    pub max_frames: usize,
    /// Delay applied to this route for path PDC.
    pub delay_samples: usize,
    /// Whether the route is active.
    pub enabled: bool,
    /// Linear route gain.
    pub gain: f32,
    /// Explicit source/destination channel conversion.
    pub channel_mode: PluginBusChannelMode,
}

/// Preallocated route storage for auxiliary outputs and sidechain inputs.
pub struct PluginBusRouteBuffers {
    routes: Vec<PluginBusRouteBuffer>,
}

struct PluginBusRouteBuffer {
    samples: Vec<AtomicStereoSample>,
    delay: Vec<AtomicStereoSample>,
    cursor: usize,
    config: PluginBusRouteBufferConfig,
}

impl PluginBusRouteBuffers {
    /// Allocates all route and delay storage outside the RT callback.
    pub fn new(configs: &[PluginBusRouteBufferConfig]) -> Result<Self, GraphCompileError> {
        let mut routes = Vec::new();
        routes.try_reserve(configs.len()).map_err(|_| {
            GraphCompileError::InvalidPluginBusRoute("route buffer allocation failed")
        })?;
        for config in configs {
            if config.max_frames == 0
                || config.max_frames > MAX_PLUGIN_BUS_BUFFER_FRAMES
                || !config.gain.is_finite()
            {
                return Err(GraphCompileError::InvalidPluginBusRoute(
                    "route buffer requires nonzero frames and finite gain",
                ));
            }
            let delay_len = config
                .delay_samples
                .checked_add(config.max_frames)
                .ok_or(GraphCompileError::InvalidPluginBusRoute(
                    "route buffer size overflow",
                ))?
                .max(1);
            let mut samples = Vec::new();
            samples.try_reserve(config.max_frames).map_err(|_| {
                GraphCompileError::InvalidPluginBusRoute("route buffer allocation failed")
            })?;
            samples.resize_with(config.max_frames, AtomicStereoSample::default);
            let mut delay = Vec::new();
            delay.try_reserve(delay_len).map_err(|_| {
                GraphCompileError::InvalidPluginBusRoute("route buffer allocation failed")
            })?;
            delay.resize_with(delay_len, AtomicStereoSample::default);
            routes.push(PluginBusRouteBuffer {
                samples,
                delay,
                cursor: 0,
                config: *config,
            });
        }
        Ok(Self { routes })
    }

    /// Clears one block without allocating.
    pub fn clear(&self, route: usize, frames: usize) {
        let buffer = &self.routes[route];
        for sample in buffer.samples.iter().take(frames) {
            sample.store(0.0, 0.0);
        }
    }

    /// Writes one source frame, applying explicit mono/stereo conversion.
    pub fn write(&self, route: usize, frame: usize, left: f32, right: f32) {
        let buffer = &self.routes[route];
        let (left, right) = match buffer.config.channel_mode {
            PluginBusChannelMode::Native => (left, right),
            PluginBusChannelMode::MonoToStereo => (left, left),
            PluginBusChannelMode::StereoToMono => {
                let mono = (left + right) * 0.5;
                (mono, mono)
            }
        };
        buffer.samples[frame].store(left, right);
    }

    /// Advances route delay rings by the actual completed block size.
    pub fn finish_block(&mut self, frames: usize) {
        for buffer in &mut self.routes {
            buffer.cursor =
                (buffer.cursor + frames.min(buffer.config.max_frames)) % buffer.delay.len();
        }
    }

    /// Mixes one delayed route frame into a destination sidechain/input buffer.
    pub fn mix_into(&mut self, route: usize, frame: usize, left: &mut f32, right: &mut f32) {
        let buffer = &mut self.routes[route];
        let (source_left, source_right) = buffer.samples[frame].load();
        let delay_index = (buffer.cursor + frame) % buffer.delay.len();
        buffer.delay[delay_index].store(source_left, source_right);
        let read_index = (delay_index + buffer.delay.len()
            - buffer.config.delay_samples % buffer.delay.len())
            % buffer.delay.len();
        let (delayed_left, delayed_right) = buffer.delay[read_index].load();
        if buffer.config.enabled {
            *left += delayed_left * buffer.config.gain;
            *right += delayed_right * buffer.config.gain;
        }
    }
}

/// Validates one persisted plugin bus route against adapter descriptors without touching RT state.
pub fn plan_plugin_bus_routes(
    project: &Project,
    descriptors: &HashMap<InstanceId, PluginBusDescriptor>,
) -> Result<Vec<PluginBusRoutePlan>, GraphCompileError> {
    let mut plans = Vec::new();
    for route in project.mixer().sends() {
        if route.source_output.is_none() && route.destination_input.is_none() {
            continue;
        }
        if route.source == route.destination {
            return Err(GraphCompileError::InvalidPluginBusRoute(
                "plugin bus route cannot target its source track",
            ));
        }
        let source_track =
            project
                .track(route.source)
                .ok_or(GraphCompileError::InvalidPluginBusRoute(
                    "source track is missing",
                ))?;
        let destination_track =
            project
                .track(route.destination)
                .ok_or(GraphCompileError::InvalidPluginBusRoute(
                    "destination track is missing",
                ))?;
        let source_desc = route
            .source_output
            .as_ref()
            .map(|port| {
                descriptors
                    .get(&port.instance)
                    .ok_or(GraphCompileError::InvalidPluginBusRoute(
                        "source plugin bus descriptor is missing",
                    ))
            })
            .transpose()?;
        let destination_desc = route
            .destination_input
            .as_ref()
            .map(|port| {
                descriptors
                    .get(&port.instance)
                    .ok_or(GraphCompileError::InvalidPluginBusRoute(
                        "destination plugin bus descriptor is missing",
                    ))
            })
            .transpose()?;
        if let Some(port) = &route.source_output
            && !source_track
                .chain()
                .iter()
                .any(|effect| effect.id() == port.instance)
        {
            return Err(GraphCompileError::InvalidPluginBusRoute(
                "source plugin bus instance is not on its route track",
            ));
        }
        if let Some(port) = &route.destination_input
            && !destination_track
                .chain()
                .iter()
                .any(|effect| effect.id() == port.instance)
        {
            return Err(GraphCompileError::InvalidPluginBusRoute(
                "destination plugin bus instance is not on its route track",
            ));
        }
        let output_channels = route
            .source_output
            .as_ref()
            .map(|port| {
                source_desc
                    .expect("source descriptor was resolved")
                    .outputs
                    .iter()
                    .find(|bus| bus.index == port.bus)
                    .map(|bus| bus.channels)
                    .ok_or(GraphCompileError::InvalidPluginBusRoute(
                        "source output bus is unavailable",
                    ))
            })
            .transpose()?
            .unwrap_or(2);
        let input_channels = route
            .destination_input
            .as_ref()
            .map(|port| {
                destination_desc
                    .expect("destination descriptor was resolved")
                    .inputs
                    .iter()
                    .find(|bus| bus.index == port.bus)
                    .map(|bus| bus.channels)
                    .ok_or(GraphCompileError::InvalidPluginBusRoute(
                        "destination input bus is unavailable",
                    ))
            })
            .transpose()?
            .unwrap_or(2);
        let channel_mode = channel_mode_for(output_channels, input_channels)?;
        plans.push(PluginBusRoutePlan {
            source: route.source,
            destination: route.destination,
            source_output: route.source_output.clone(),
            destination_input: route.destination_input.clone(),
            channel_mode,
            path_latency_samples: source_desc
                .map_or(0, |d| d.latency_samples)
                .saturating_add(destination_desc.map_or(0, |d| d.latency_samples)),
        });
    }
    Ok(plans)
}

/// Computes the complete upstream latency for one route in the bus graph.
///
/// `edges` contains source, destination, and whether the send is enabled. The
/// returned value includes every enabled upstream track latency and the route
/// destination latency; it is evaluated during graph compilation, never on RT.
pub fn plan_bus_path_latency(
    source: TrackId,
    destination: TrackId,
    edges: &[(TrackId, TrackId, bool)],
    track_latencies: &HashMap<TrackId, u32>,
) -> Result<u32, GraphCompileError> {
    fn path_latency(
        node: TrackId,
        destination: TrackId,
        edges: &[(TrackId, TrackId, bool)],
        track_latencies: &HashMap<TrackId, u32>,
        visiting: &mut Vec<TrackId>,
    ) -> Result<Option<u32>, GraphCompileError> {
        if visiting.contains(&node) {
            return Err(GraphCompileError::RoutingCycle);
        }
        visiting.push(node);
        let own = track_latencies.get(&node).copied().unwrap_or(0);
        if node == destination {
            visiting.pop();
            return Ok(Some(own));
        }
        let mut downstream = None;
        let mut saw_cycle = false;
        for (_, child, _) in edges
            .iter()
            .filter(|(parent, _, enabled)| *enabled && *parent == node)
        {
            match path_latency(*child, destination, edges, track_latencies, visiting) {
                Ok(Some(latency)) => downstream = Some(downstream.unwrap_or(0).max(latency)),
                Ok(None) => {}
                Err(GraphCompileError::RoutingCycle) => saw_cycle = true,
                Err(error) => return Err(error),
            }
        }
        visiting.pop();
        match downstream {
            Some(latency) => Ok(Some(own.saturating_add(latency))),
            None if saw_cycle => Err(GraphCompileError::RoutingCycle),
            None => Ok(None),
        }
    }

    let mut visiting = Vec::new();
    path_latency(source, destination, edges, track_latencies, &mut visiting)?.ok_or(
        GraphCompileError::InvalidPluginBusRoute("destination is not reachable from source"),
    )
}

fn channel_mode_for(
    output_channels: u32,
    input_channels: u32,
) -> Result<PluginBusChannelMode, GraphCompileError> {
    match (output_channels, input_channels) {
        (1, 1) | (2, 2) => Ok(PluginBusChannelMode::Native),
        (1, 2) => Ok(PluginBusChannelMode::MonoToStereo),
        (2, 1) => Ok(PluginBusChannelMode::StereoToMono),
        _ => Err(GraphCompileError::InvalidPluginBusRoute(
            "plugin bus channel count must be mono or stereo",
        )),
    }
}

fn plugin_bus_info(bus: &float_plugin_sandbox::SandboxBusDescriptor) -> PluginBusInfo {
    let role = match bus.role {
        SandboxBusRole::Main => PluginBusRole::Main,
        SandboxBusRole::Sidechain => PluginBusRole::Sidechain,
        SandboxBusRole::Auxiliary => PluginBusRole::Auxiliary,
    };
    PluginBusInfo {
        index: bus.index,
        channels: bus.channels,
        name: bus.name.clone(),
        role,
        active: bus.active,
        is_main: matches!(role, PluginBusRole::Main),
        is_sidechain: matches!(role, PluginBusRole::Sidechain),
        supports_mono: bus.channels == 1,
        supports_stereo: bus.channels == 2,
    }
}

#[cfg(test)]
mod plugin_bus_planner_tests {
    use super::*;

    #[test]
    fn offline_compiler_changes_only_its_own_foreign_plugin_mode() {
        let live = GraphCompiler::new();
        let offline = live.clone().with_offline_rendering();
        assert_eq!(
            live.vst3_process_mode,
            float_plugin_sandbox::Vst3ProcessMode::Realtime
        );
        assert!(!live.offline_rendering);
        assert_eq!(
            offline.vst3_process_mode,
            float_plugin_sandbox::Vst3ProcessMode::Offline
        );
        assert!(offline.offline_rendering);
    }

    #[test]
    fn offline_mode_warning_distinguishes_confirmed_and_fallback_children() {
        assert_eq!(offline_mode_warning_code(Some(true)), None);
        assert_eq!(
            offline_mode_warning_code(Some(false)),
            Some("plugin_offline_render_unsupported")
        );
        assert_eq!(
            offline_mode_warning_code(None),
            Some("plugin_offline_render_mode_unverified")
        );
    }

    #[test]
    fn planner_requires_explicit_mono_conversion_direction() {
        assert_eq!(
            channel_mode_for(1, 2).unwrap(),
            PluginBusChannelMode::MonoToStereo
        );
        assert_eq!(
            channel_mode_for(2, 1).unwrap(),
            PluginBusChannelMode::StereoToMono
        );
        assert!(channel_mode_for(4, 2).is_err());
    }

    #[test]
    fn path_latency_includes_all_upstream_bus_stages_and_rejects_cycles() {
        let a = TrackId::from_uuid(uuid::Uuid::from_u128(1));
        let b = TrackId::from_uuid(uuid::Uuid::from_u128(2));
        let c = TrackId::from_uuid(uuid::Uuid::from_u128(3));
        let mut latencies = HashMap::new();
        latencies.insert(a, 10);
        latencies.insert(b, 20);
        latencies.insert(c, 30);
        let edges = vec![(a, b, true), (b, c, true)];
        assert_eq!(plan_bus_path_latency(a, c, &edges, &latencies).unwrap(), 60);
        let cyclic = vec![(a, b, true), (b, a, true)];
        assert_eq!(
            plan_bus_path_latency(a, c, &cyclic, &latencies),
            Err(GraphCompileError::RoutingCycle)
        );
    }

    #[test]
    fn path_latency_uses_only_reaching_branch_and_maximizes_forked_dag() {
        let a = TrackId::from_uuid(uuid::Uuid::from_u128(11));
        let b = TrackId::from_uuid(uuid::Uuid::from_u128(12));
        let c = TrackId::from_uuid(uuid::Uuid::from_u128(13));
        let dead = TrackId::from_uuid(uuid::Uuid::from_u128(14));
        let e = TrackId::from_uuid(uuid::Uuid::from_u128(15));
        let mut latencies = HashMap::new();
        latencies.insert(a, 3);
        latencies.insert(b, 20);
        latencies.insert(c, 7);
        latencies.insert(dead, 10_000);
        latencies.insert(e, 2);
        let edges = vec![(a, b, true), (b, c, true), (a, c, true), (a, dead, true)];
        assert_eq!(plan_bus_path_latency(a, c, &edges, &latencies).unwrap(), 30);

        let unrelated_cycle = vec![
            (a, c, true),
            (a, dead, true),
            (dead, e, true),
            (e, dead, true),
        ];
        assert_eq!(
            plan_bus_path_latency(a, c, &unrelated_cycle, &latencies).unwrap(),
            10
        );
    }

    #[test]
    fn path_latency_rejects_cycle_when_it_is_the_only_route() {
        let a = TrackId::from_uuid(uuid::Uuid::from_u128(21));
        let b = TrackId::from_uuid(uuid::Uuid::from_u128(22));
        let c = TrackId::from_uuid(uuid::Uuid::from_u128(23));
        let edges = vec![(a, b, true), (b, a, true)];
        assert_eq!(
            plan_bus_path_latency(a, c, &edges, &HashMap::new()),
            Err(GraphCompileError::RoutingCycle)
        );
    }

    #[test]
    fn route_buffers_apply_gain_mute_conversion_and_one_sample_pdc() {
        let mut buffers = PluginBusRouteBuffers::new(&[
            PluginBusRouteBufferConfig {
                max_frames: 4,
                delay_samples: 1,
                enabled: true,
                gain: 0.5,
                channel_mode: PluginBusChannelMode::StereoToMono,
            },
            PluginBusRouteBufferConfig {
                max_frames: 4,
                delay_samples: 0,
                enabled: true,
                gain: 1.0,
                channel_mode: PluginBusChannelMode::MonoToStereo,
            },
        ])
        .unwrap();
        buffers.clear(0, 4);
        buffers.write(0, 0, 1.0, 0.0);
        let mut outputs = Vec::new();
        for frame in 0..2 {
            let mut left = 0.0;
            let mut right = 0.0;
            buffers.mix_into(0, frame, &mut left, &mut right);
            outputs.push((left, right));
        }
        assert_eq!(outputs[0], (0.0, 0.0));
        assert_eq!(outputs[1], (0.25, 0.25));
        buffers.finish_block(2);
        buffers.clear(0, 2);
        buffers.write(0, 0, 2.0, -2.0);
        let mut left = 0.0;
        let mut right = 0.0;
        buffers.mix_into(0, 0, &mut left, &mut right);
        assert_eq!((left, right), (0.0, 0.0));
        buffers.finish_block(1);
        buffers.write(1, 0, 1.0, -1.0);
        let mut left = 0.0;
        let mut right = 0.0;
        buffers.mix_into(1, 0, &mut left, &mut right);
        assert_eq!((left, right), (1.0, 1.0));
        assert!(
            PluginBusRouteBuffers::new(&[PluginBusRouteBufferConfig {
                max_frames: 0,
                delay_samples: 0,
                enabled: true,
                gain: 1.0,
                channel_mode: PluginBusChannelMode::Native,
            }])
            .is_err()
        );
    }
}

/// v3 §5 graph compilation failure.
#[derive(Clone, Debug, Error, PartialEq)]
pub enum GraphCompileError {
    /// An audio clip referenced a buffer not loaded by the media Service.
    #[error("media {0:?} is not loaded for playback")]
    MissingMedia(MediaId),
    /// A clip could not obtain its independent streaming read-ahead cursor.
    #[error("media read-ahead cursor could not be created")]
    MediaReadAhead,
    /// A proxy did not match the project timeline sample rate.
    #[error("media {media:?} has sample rate {actual}, expected {expected}")]
    SampleRateMismatch {
        /// Media with the mismatched proxy.
        media: MediaId,
        /// Project timeline rate.
        expected: u32,
        /// Loaded proxy rate.
        actual: u32,
    },
    /// A timeline value overflowed or could not be represented.
    #[error("invalid compiled timeline range")]
    InvalidTimelineRange,
    /// A BuiltIn processor could not be instantiated from persisted project data.
    #[error("plug-in {plugin_id} could not be compiled: {message}")]
    Plugin {
        /// Stable plug-in identifier.
        plugin_id: String,
        /// Structured backend error rendered without retaining an allocation-prone source.
        message: String,
    },
    /// A content-addressed plug-in state could not be loaded or verified.
    #[error("plug-in state {hash} could not be loaded: {message}")]
    PluginState {
        /// Requested state digest.
        hash: String,
        /// Persistence or state-decoding failure.
        message: String,
    },
    /// A live external plug-in could not provide its opaque state for persistence.
    #[error("live plug-in {instance:?} state capture failed: {message}")]
    PluginStateCapture {
        /// Runtime effect instance whose state could not be captured.
        instance: InstanceId,
        /// Sanitized backend failure.
        message: String,
    },
    /// Persisted bus sends contained a cycle that command validation should reject.
    #[error("bus send routing contains a cycle")]
    RoutingCycle,
    /// A persisted plugin bus route failed descriptor or channel validation.
    #[error("invalid plugin bus route: {0}")]
    InvalidPluginBusRoute(&'static str),
}

/// One graph fidelity warning associated with an effect instance.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GraphCompileWarning {
    /// Stable machine-readable warning code.
    pub code: &'static str,
    /// Affected effect instance.
    pub instance_id: InstanceId,
}

fn offline_mode_warning_code(enabled: Option<bool>) -> Option<&'static str> {
    match enabled {
        Some(true) => None,
        Some(false) => Some("plugin_offline_render_unsupported"),
        None => Some("plugin_offline_render_mode_unverified"),
    }
}

/// Runtime health for one plug-in instance in the compiled graph.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginHealthSnapshot {
    /// Affected effect instance.
    pub instance_id: InstanceId,
    /// Current sandbox health classification.
    pub health: PluginHealth,
    /// Sanitized, stable failure code for UI and automation diagnostics.
    pub reason: Option<String>,
    /// Whether the plugin's latency is clamped because it exceeds MAX_SANDBOX_LATENCY_SAMPLES.
    pub latency_clamped: bool,
    /// The raw (unclamped) latency reported by the plugin.
    pub raw_latency: u32,
    /// Lifetime count of missed sandbox output blocks; separate from device xruns.
    pub underruns: u64,
}

/// v3 §5 Service-side compiler from immutable Project snapshot to direct RT references.
#[derive(Clone, Default)]
pub struct GraphCompiler {
    precompile_cache: Arc<Mutex<PrecompileCache>>,
    project_dir: Option<PathBuf>,
    disabled_backends: DisabledPluginBackends,
    disabled_plugins: std::collections::HashSet<String>,
    /// Largest render block handed to a sandboxed plug-in; `0` means the default.
    max_block_frames: usize,
    /// Process mode for VST3 children created by this compiler.
    vst3_process_mode: float_plugin_sandbox::Vst3ProcessMode,
    /// Whether Audio Unit children should request the offline-render property.
    offline_rendering: bool,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
struct PrecompileKey {
    media: MediaId,
    source_identity: [u8; 32],
    source_start: usize,
    source_len: usize,
    sample_rate: u32,
    channels: u16,
    pitch_bits: u64,
    duration_bits: u64,
}

#[derive(Default)]
struct PrecompileCache {
    values: HashMap<PrecompileKey, Arc<Vec<f32>>>,
    order: VecDeque<PrecompileKey>,
    bytes: usize,
}

impl PrecompileCache {
    fn get(&mut self, key: PrecompileKey) -> Option<Arc<Vec<f32>>> {
        let value = self.values.get(&key).cloned()?;
        if let Some(position) = self.order.iter().position(|candidate| *candidate == key) {
            self.order.remove(position);
        }
        self.order.push_back(key);
        Some(value)
    }

    fn insert(&mut self, key: PrecompileKey, value: Arc<Vec<f32>>) {
        const MAX_ENTRIES: usize = 64;
        const MAX_BYTES: usize = 256 * 1024 * 1024;
        let value_bytes = value.len().saturating_mul(size_of::<f32>());
        if value_bytes > MAX_BYTES {
            return;
        }
        if let Some(previous) = self.values.remove(&key) {
            self.bytes = self.bytes.saturating_sub(previous.len() * size_of::<f32>());
            if let Some(position) = self.order.iter().position(|candidate| *candidate == key) {
                self.order.remove(position);
            }
        }
        if !self.values.contains_key(&key) {
            self.order.push_back(key);
        }
        self.bytes = self.bytes.saturating_add(value_bytes);
        self.values.insert(key, value);
        while self.order.len() > MAX_ENTRIES || self.bytes > MAX_BYTES {
            if let Some(oldest) = self.order.pop_front()
                && let Some(removed) = self.values.remove(&oldest)
            {
                self.bytes = self.bytes.saturating_sub(removed.len() * size_of::<f32>());
            }
        }
    }
}

#[cfg(test)]
mod precompile_cache_tests {
    use super::*;

    fn key(identity: u8) -> PrecompileKey {
        PrecompileKey {
            media: MediaId::from_uuid(uuid::Uuid::from_u128(1)),
            source_identity: [identity; 32],
            source_start: 0,
            source_len: 16,
            sample_rate: 48_000,
            channels: 2,
            pitch_bits: 0.5_f64.to_bits(),
            duration_bits: 1.0_f64.to_bits(),
        }
    }

    #[test]
    fn compiled_audio_cache_distinguishes_source_identity_and_refreshes_lru() {
        let mut cache = PrecompileCache::default();
        let original = Arc::new(vec![0.25_f32; 8]);
        cache.insert(key(1), Arc::clone(&original));
        cache.insert(key(2), Arc::new(vec![0.5_f32; 8]));
        assert!(Arc::ptr_eq(&cache.get(key(1)).unwrap(), &original));

        for identity in 3..=65 {
            cache.insert(key(identity), Arc::new(vec![identity as f32; 8]));
        }
        assert!(cache.values.len() <= 64);
        assert!(
            cache.get(key(1)).is_some(),
            "a cache hit promotes the entry"
        );
        assert!(
            cache.get(key(2)).is_none(),
            "least recently used entry is evicted"
        );
    }
}

/// Environment variable listing plug-in backends to treat as unavailable
/// (`clap`, `vst3`, `au`, comma separated, or `all`). Used by the degrade matrix so agents can
/// verify that a project keeps playing with every foreign backend missing.
pub const DISABLED_PLUGIN_BACKENDS_ENV: &str = "FLOAT_DISABLED_PLUGIN_BACKENDS";

/// Which foreign plug-in backends the compiler must bypass as `plugin_unavailable`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DisabledPluginBackends {
    /// Bypass CLAP effects.
    pub clap: bool,
    /// Bypass VST3 effects.
    pub vst3: bool,
    /// Bypass Audio Unit effects.
    pub au: bool,
}

impl DisabledPluginBackends {
    /// Nothing disabled.
    pub const NONE: Self = Self {
        clap: false,
        vst3: false,
        au: false,
    };

    /// Every foreign backend disabled (built-ins always stay available).
    pub const ALL: Self = Self {
        clap: true,
        vst3: true,
        au: true,
    };

    /// Parses `clap,vst3,au` / `all`; unknown names are ignored.
    pub fn parse(list: &str) -> Self {
        let mut result = Self::NONE;
        for item in list.split(',').map(|item| item.trim().to_ascii_lowercase()) {
            match item.as_str() {
                "all" => return Self::ALL,
                "clap" => result.clap = true,
                "vst3" => result.vst3 = true,
                "au" => result.au = true,
                _ => {}
            }
        }
        result
    }

    /// Reads [`DISABLED_PLUGIN_BACKENDS_ENV`].
    pub fn from_env() -> Self {
        std::env::var(DISABLED_PLUGIN_BACKENDS_ENV)
            .map(|value| Self::parse(&value))
            .unwrap_or(Self::NONE)
    }

    /// Whether effects of `backend` must be bypassed.
    pub const fn contains(&self, backend: float_core::PluginBackendKind) -> bool {
        match backend {
            float_core::PluginBackendKind::BuiltIn => false,
            float_core::PluginBackendKind::Clap => self.clap,
            float_core::PluginBackendKind::Vst3 => self.vst3,
            float_core::PluginBackendKind::Au => self.au,
        }
    }
}

/// Whether an active lane drives a parameter of one effect on `track`.
/// ADR-0090: resolves an instance's media slots into pad samples.
///
/// Returns the resolved slots and whether any assigned slot could not be
/// satisfied. A slot the map cannot satisfy — missing, or a streaming proxy that
/// could under-run under an audio callback — resolves to `None`, which leaves
/// that pad on its synthetic voice rather than failing the whole graph.
fn resolve_plugin_media(
    effect: &float_core::EffectInstance,
    media: &PlaybackMedia,
) -> (Vec<Option<float_dsp::PadSample>>, bool) {
    if effect.media_slots().is_empty() {
        return (Vec::new(), false);
    }
    let mut missing = false;
    let resolved = effect
        .media_slots()
        .iter()
        .map(|slot| {
            let id = (*slot)?;
            let buffer = media.get(&id).filter(|buffer| buffer.is_resident());
            let sample = buffer.and_then(|buffer| {
                float_dsp::PadSample::new(
                    buffer.samples().into(),
                    buffer.channels(),
                    buffer.sample_rate(),
                )
            });
            missing |= sample.is_none();
            sample
        })
        .collect();
    (resolved, missing)
}

fn has_active_plugin_automation(track: &float_core::Track, instance: InstanceId) -> bool {
    track.automation().iter().any(|lane| {
        lane.state() == &AutomationLaneState::Active
            && matches!(
                lane.target(),
                AutomationTarget::Plugin { instance_id, .. } if *instance_id == instance
            )
    })
}

impl GraphCompiler {
    /// Creates a stateless Phase 0 compiler honouring [`DISABLED_PLUGIN_BACKENDS_ENV`].
    pub fn new() -> Self {
        Self {
            precompile_cache: Arc::new(Mutex::new(PrecompileCache::default())),
            project_dir: None,
            disabled_backends: DisabledPluginBackends::from_env(),
            disabled_plugins: Default::default(),
            max_block_frames: 0,
            vst3_process_mode: float_plugin_sandbox::Vst3ProcessMode::Realtime,
            offline_rendering: false,
        }
    }

    /// Creates a compiler that can resolve content-addressed plug-in state.
    pub fn with_project_dir(project_dir: impl Into<PathBuf>) -> Self {
        Self {
            precompile_cache: Arc::new(Mutex::new(PrecompileCache::default())),
            project_dir: Some(project_dir.into()),
            disabled_backends: DisabledPluginBackends::from_env(),
            disabled_plugins: Default::default(),
            max_block_frames: 0,
            vst3_process_mode: float_plugin_sandbox::Vst3ProcessMode::Realtime,
            offline_rendering: false,
        }
    }

    pub(crate) fn project_dir(&self) -> Option<&std::path::Path> {
        self.project_dir.as_deref()
    }

    /// Overrides the environment-derived backend bypass set (tests, degrade matrix).
    pub fn with_disabled_backends(mut self, disabled: DisabledPluginBackends) -> Self {
        self.disabled_backends = disabled;
        self
    }

    /// Sets the largest block a sandboxed plug-in processes in one call.
    ///
    /// A sandbox returns each call's audio on the following call, so this is also
    /// the transport latency of every foreign instance. It should match the audio
    /// device buffer: a render longer than this is split, and in real time the
    /// second part of such a split reaches a child that has not yet had a callback
    /// period to process the first. Values are clamped to
    /// `1..=MAX_SANDBOX_BLOCK_FRAMES`.
    pub fn with_max_block_frames(mut self, frames: usize) -> Self {
        self.max_block_frames = frames.clamp(1, float_plugin_sandbox::MAX_SANDBOX_BLOCK_FRAMES);
        self
    }

    /// Selects offline processing for VST3 and Audio Unit children.
    pub(crate) fn with_offline_rendering(mut self) -> Self {
        self.vst3_process_mode = float_plugin_sandbox::Vst3ProcessMode::Offline;
        self.offline_rendering = true;
        self
    }

    /// Largest block handed to a sandboxed plug-in by graphs from this compiler.
    pub fn max_block_frames(&self) -> usize {
        if self.max_block_frames == 0 {
            float_plugin_sandbox::DEFAULT_SANDBOX_BLOCK_FRAMES
        } else {
            self.max_block_frames
        }
    }

    /// The backend bypass set in effect.
    pub const fn disabled_backends(&self) -> DisabledPluginBackends {
        self.disabled_backends
    }

    /// Sets app-level exclusions before any foreign code is instantiated.
    pub fn with_disabled_plugins(mut self, ids: impl IntoIterator<Item = String>) -> Self {
        self.disabled_plugins = ids.into_iter().collect();
        self
    }

    /// Resolves every clip placement and embeds media `Arc` references into the graph.
    ///
    /// Every built-in processor is created from scratch. Use
    /// [`Self::compile_reusing`] when the result replaces a graph that is
    /// currently being rendered.
    pub fn compile(
        &self,
        project: &Project,
        media: &PlaybackMedia,
        generation: u64,
    ) -> Result<CompiledGraph, GraphCompileError> {
        self.compile_reusing(project, media, generation, &BuiltinProcessorPool::default())
    }

    /// Compiles a graph that adopts still-matching built-in processors from `pool`.
    ///
    /// This is what keeps a reverb tail alive across a structural edit. Only pass a
    /// pool taken from the graph this compile will replace: the adopted processors
    /// are the live ones, so applying parameters to them is immediately audible, and
    /// a proposal that may never commit must not do that.
    pub fn compile_reusing(
        &self,
        project: &Project,
        media: &PlaybackMedia,
        generation: u64,
        pool: &BuiltinProcessorPool,
    ) -> Result<CompiledGraph, GraphCompileError> {
        let block_frames = self.max_block_frames();
        let any_solo = project.tracks().iter().any(|track| {
            matches!(track.kind(), TrackKind::Audio | TrackKind::Midi) && track.solo()
        });
        let mut tracks = Vec::new();
        let mut warnings = Vec::new();
        let mut preloaded = preload_foreign_processors(self, project, pool, block_frames);
        for track in project.tracks().iter().filter(|track| {
            matches!(
                track.kind(),
                TrackKind::Audio | TrackKind::Midi | TrackKind::Bus | TrackKind::Master
            )
        }) {
            let mut processors = Vec::new();
            let enabled_effects = track
                .chain()
                .iter()
                .filter(|effect| effect.enabled())
                .collect::<Vec<_>>();
            let clap_only = !enabled_effects.is_empty()
                && enabled_effects.iter().all(|effect| {
                    effect.plugin_id().backend == float_core::PluginBackendKind::Clap
                });
            let mut hosted_specs = Vec::new();
            let mut hosted_processors = Vec::new();
            for effect in track.chain().iter() {
                if !effect.enabled()
                    && (effect.plugin_id().backend == float_core::PluginBackendKind::Clap
                        || clap_only)
                {
                    // Legacy CLAP chains are rebuilt when enabled. A clap-only
                    // track replaces `processors` below, so bypassed built-ins in
                    // that chain would otherwise be constructed and discarded.
                    continue;
                }
                let state = if let Some(state_ref) = effect.state_ref() {
                    let Some(project_dir) = &self.project_dir else {
                        warnings.push(GraphCompileWarning {
                            code: "plugin_state_load_failed",
                            instance_id: effect.id(),
                        });
                        continue;
                    };
                    match float_persist::load_plugin_state(project_dir, state_ref) {
                        Ok(state) => Some(state),
                        Err(_) => {
                            warnings.push(GraphCompileWarning {
                                code: "plugin_state_load_failed",
                                instance_id: effect.id(),
                            });
                            continue;
                        }
                    }
                } else {
                    None
                };
                let backend_key = match effect.plugin_id().backend {
                    float_core::PluginBackendKind::BuiltIn => "builtin",
                    float_core::PluginBackendKind::Clap => "clap",
                    float_core::PluginBackendKind::Vst3 => "vst3",
                    float_core::PluginBackendKind::Au => "au",
                };
                if self.disabled_backends.contains(effect.plugin_id().backend)
                    || self
                        .disabled_plugins
                        .contains(&format!("{backend_key}:{}", effect.plugin_id().id))
                {
                    // Degrade exactly like a missing SDK/bundle: bypass and surface health.
                    warnings.push(GraphCompileWarning {
                        code: "plugin_unavailable",
                        instance_id: effect.id(),
                    });
                    continue;
                }
                if let Some((chain, timeline_midi_ledger)) =
                    pool.adopt_foreign(effect, project.meta().sample_rate(), block_frames)
                {
                    processors.push(CompiledProcessor {
                        instance_id: effect.id(),
                        plugin_id: effect.plugin_id().id.clone(),
                        bypassed: AtomicBool::new(!effect.enabled()),
                        latency_samples: AtomicU32::new(sandbox_latency(&chain, block_frames)),
                        processor: CompiledProcessorKind::SandboxGain(chain),
                        timeline_midi_ledger: Some(timeline_midi_ledger),
                        meter: None,
                        previewed: AtomicBool::new(false),
                    });
                    continue;
                }
                if effect.plugin_id().backend == float_core::PluginBackendKind::Clap {
                    if !clap_only {
                        warnings.push(GraphCompileWarning {
                            code: "plugin_mixed_backend_chain_unsupported",
                            instance_id: effect.id(),
                        });
                        continue;
                    }
                    let Some(kind) = HostedProcessorKind::from_plugin_id(&effect.plugin_id().id)
                    else {
                        warnings.push(GraphCompileWarning {
                            code: "plugin_instantiate_failed",
                            instance_id: effect.id(),
                        });
                        continue;
                    };
                    let mut initial_parameters = Vec::with_capacity(effect.params().len());
                    let mut invalid_parameter = false;
                    for (parameter, value) in effect.params() {
                        let Some(parameter_id) = kind.parameter_id(parameter) else {
                            invalid_parameter = true;
                            break;
                        };
                        initial_parameters.push((parameter_id, *value));
                    }
                    if invalid_parameter {
                        warnings.push(GraphCompileWarning {
                            code: "plugin_parameter_invalid",
                            instance_id: effect.id(),
                        });
                        continue;
                    }
                    let chain_index = hosted_specs.len();
                    hosted_specs.push(RetainedClapSpec {
                        plugin_id: effect.plugin_id().id.clone(),
                        state,
                        initial_parameters,
                    });
                    hosted_processors.push(CompiledProcessor {
                        instance_id: effect.id(),
                        plugin_id: effect.plugin_id().id.clone(),
                        bypassed: AtomicBool::new(!effect.enabled()),
                        latency_samples: std::sync::atomic::AtomicU32::new(0),
                        processor: CompiledProcessorKind::Hosted { chain_index, kind },
                        timeline_midi_ledger: Some(Arc::new(TimelineMidiLedger::new())),
                        meter: None,
                        previewed: AtomicBool::new(false),
                    });
                    continue;
                }
                if effect.plugin_id().backend == float_core::PluginBackendKind::Vst3 {
                    if effect.plugin_id().id == "dev.floatdaw.sandbox-gain" {
                        warnings.push(GraphCompileWarning {
                            code: "plugin_unavailable",
                            instance_id: effect.id(),
                        });
                        continue;
                    }
                    if effect.plugin_id().id != "dev.floatdaw.sandbox-gain-test"
                        && effect.plugin_id().id != MULTIBUS_TEST_PLUGIN_ID
                    {
                        // Any scanned VST3 resolves here: a class id or bundle
                        // stem recorded by the scanner, or a bundle path from an
                        // older project. Only the deterministic test tenant below
                        // is special-cased. An identifier that resolves to
                        // nothing degrades exactly like a missing SDK.
                        let Some(target) =
                            float_plugin::resolve_vst3_target(&effect.plugin_id().id)
                        else {
                            warnings.push(GraphCompileWarning {
                                code: "plugin_unavailable",
                                instance_id: effect.id(),
                            });
                            continue;
                        };
                        let chain = preloaded.remove(&effect.id()).unwrap_or_else(|| {
                            SandboxGainChain::new_vst3_with_options(
                                &target.bundle,
                                target.class_id.as_deref(),
                                float_plugin_sandbox::SandboxPrepareOptions {
                                    sample_rate: f64::from(project.meta().sample_rate()),
                                    max_block_frames:
                                        float_plugin_sandbox::MAX_SANDBOX_BLOCK_FRAMES,
                                    vst3_process_mode: self.vst3_process_mode,
                                    offline_rendering: self.offline_rendering,
                                    ..Default::default()
                                },
                            )
                            .map(Arc::new)
                            .map_err(|error| error.to_string())
                        });
                        let Ok(chain) = chain else {
                            warnings.push(GraphCompileWarning {
                                code: "plugin_instantiate_failed",
                                instance_id: effect.id(),
                            });
                            continue;
                        };
                        let reflected = effect.state_ref().map(|state_ref| state_ref.hash.clone());
                        if let Some(state) = state.as_deref() {
                            match chain.load_state_detailed(state) {
                                Ok(float_plugin_sandbox::PluginStateRestoreOutcome::Complete) => {}
                                Ok(float_plugin_sandbox::PluginStateRestoreOutcome::ControllerStateRejected) => {
                                    warnings.push(GraphCompileWarning {
                                        code: "plugin_controller_state_restore_failed",
                                        instance_id: effect.id(),
                                    });
                                }
                                Err(_) => {
                                    warnings.push(GraphCompileWarning {
                                        code: "plugin_state_load_failed",
                                        instance_id: effect.id(),
                                    });
                                    continue;
                                }
                            }
                        }
                        chain.set_reflected_state(reflected);
                        let processor = CompiledProcessor {
                            instance_id: effect.id(),
                            plugin_id: effect.plugin_id().id.clone(),
                            bypassed: AtomicBool::new(!effect.enabled()),
                            latency_samples: std::sync::atomic::AtomicU32::new(sandbox_latency(
                                &chain,
                                block_frames,
                            )),
                            processor: CompiledProcessorKind::SandboxGain(chain),
                            timeline_midi_ledger: Some(Arc::new(TimelineMidiLedger::new())),
                            meter: None,
                            previewed: AtomicBool::new(false),
                        };
                        let mut valid = true;
                        for (parameter, value) in effect.params() {
                            if !processor.set_parameter_rt(None, parameter, *value, 0) {
                                valid = false;
                                break;
                            }
                        }
                        if valid {
                            processors.push(processor);
                        } else {
                            warnings.push(GraphCompileWarning {
                                code: "plugin_parameter_invalid",
                                instance_id: effect.id(),
                            });
                        }
                        continue;
                    }
                    let chain = if effect.plugin_id().id == MULTIBUS_TEST_PLUGIN_ID {
                        // The deterministic multi-bus tenant has no in-process
                        // fallback: a silently local stand-in would prove nothing
                        // about bus transport.
                        match SandboxGainChain::new_multibus_test(
                            float_plugin_sandbox::SandboxPrepareOptions {
                                sample_rate: f64::from(project.meta().sample_rate()),
                                max_block_frames: float_plugin_sandbox::MAX_SANDBOX_BLOCK_FRAMES,
                                ..Default::default()
                            },
                        ) {
                            Ok(chain) => chain,
                            Err(_) => {
                                warnings.push(GraphCompileWarning {
                                    code: "plugin_unavailable",
                                    instance_id: effect.id(),
                                });
                                continue;
                            }
                        }
                    } else {
                        SandboxGainChain::new_with_options(
                            effect.latency_samples(),
                            float_plugin_sandbox::SandboxPrepareOptions {
                                sample_rate: f64::from(project.meta().sample_rate()),
                                max_block_frames: float_plugin_sandbox::MAX_SANDBOX_BLOCK_FRAMES,
                                ..Default::default()
                            },
                        )
                    };
                    if let Some(state) = state.as_deref()
                        && chain.load_state(state).is_err()
                    {
                        warnings.push(GraphCompileWarning {
                            code: "plugin_state_load_failed",
                            instance_id: effect.id(),
                        });
                        continue;
                    }
                    chain.set_reflected_state(
                        effect.state_ref().map(|state_ref| state_ref.hash.clone()),
                    );
                    let processor = CompiledProcessor {
                        instance_id: effect.id(),
                        plugin_id: effect.plugin_id().id.clone(),
                        bypassed: AtomicBool::new(!effect.enabled()),
                        latency_samples: std::sync::atomic::AtomicU32::new(
                            effect.latency_samples().saturating_add(block_frames as u32),
                        ),
                        processor: CompiledProcessorKind::SandboxGain(Arc::new(chain)),
                        timeline_midi_ledger: Some(Arc::new(TimelineMidiLedger::new())),
                        meter: None,
                        previewed: AtomicBool::new(false),
                    };
                    let mut valid = true;
                    for (parameter, value) in effect.params() {
                        if !processor.set_parameter_rt(None, parameter, *value, 0) {
                            valid = false;
                            break;
                        }
                    }
                    if valid {
                        processors.push(processor);
                    } else {
                        warnings.push(GraphCompileWarning {
                            code: "plugin_parameter_invalid",
                            instance_id: effect.id(),
                        });
                    }
                    continue;
                }
                if effect.plugin_id().backend == float_core::PluginBackendKind::Au {
                    let chain = preloaded.remove(&effect.id()).unwrap_or_else(|| {
                        SandboxGainChain::new_au_with_options(
                            &effect.plugin_id().id,
                            float_plugin_sandbox::SandboxPrepareOptions {
                                sample_rate: f64::from(project.meta().sample_rate()),
                                max_block_frames: float_plugin_sandbox::MAX_SANDBOX_BLOCK_FRAMES,
                                offline_rendering: self.offline_rendering,
                                ..Default::default()
                            },
                        )
                        .map(Arc::new)
                        .map_err(|error| error.to_string())
                    });
                    let Ok(chain) = chain else {
                        warnings.push(GraphCompileWarning {
                            code: "plugin_instantiate_failed",
                            instance_id: effect.id(),
                        });
                        continue;
                    };
                    if self.offline_rendering
                        && let Some(code) =
                            offline_mode_warning_code(chain.offline_rendering_enabled())
                    {
                        warnings.push(GraphCompileWarning {
                            code,
                            instance_id: effect.id(),
                        });
                    }
                    if let Some(state) = state.as_deref()
                        && chain.load_state(state).is_err()
                    {
                        warnings.push(GraphCompileWarning {
                            code: "plugin_state_load_failed",
                            instance_id: effect.id(),
                        });
                        continue;
                    }
                    chain.set_reflected_state(
                        effect.state_ref().map(|state_ref| state_ref.hash.clone()),
                    );
                    let processor = CompiledProcessor {
                        instance_id: effect.id(),
                        plugin_id: effect.plugin_id().id.clone(),
                        bypassed: AtomicBool::new(!effect.enabled()),
                        latency_samples: AtomicU32::new(sandbox_latency(&chain, block_frames)),
                        processor: CompiledProcessorKind::SandboxGain(chain),
                        timeline_midi_ledger: Some(Arc::new(TimelineMidiLedger::new())),
                        meter: None,
                        previewed: AtomicBool::new(false),
                    };
                    let mut valid = true;
                    for (parameter, value) in effect.params() {
                        if !processor.set_parameter_rt(None, parameter, *value, 0) {
                            valid = false;
                            break;
                        }
                    }
                    if valid {
                        processors.push(processor);
                    } else {
                        warnings.push(GraphCompileWarning {
                            code: "plugin_parameter_invalid",
                            instance_id: effect.id(),
                        });
                    }
                    continue;
                }
                // ADR-0090: a plug-in's media is resolved here, on the non-RT side,
                // against the same map that feeds audio clip playback.
                let (pad_media, missing_media) = resolve_plugin_media(effect, media);
                if missing_media {
                    warnings.push(GraphCompileWarning {
                        code: "plugin_media_missing",
                        instance_id: effect.id(),
                    });
                }
                let processor = match effect.plugin_id().backend {
                    float_core::PluginBackendKind::BuiltIn => match state.as_deref() {
                        // A persisted state blob is the authority, so never adopt.
                        Some(state) => RtPluginProcessor::builtin_from_state_with_media(
                            &effect.plugin_id().id,
                            project.meta().sample_rate(),
                            state,
                            effect.latency_samples(),
                            &pad_media,
                        )
                        .map(Arc::new),
                        // An automated parameter is written from the lane below, and
                        // that write would be audible on an adopted processor before
                        // this graph is published, so those effects are never adopted.
                        None => match (!has_active_plugin_automation(track, effect.id()))
                            .then(|| {
                                pool.adopt(
                                    effect.id(),
                                    &effect.plugin_id().id,
                                    project.meta().sample_rate(),
                                    effect.params(),
                                    effect.media_slots(),
                                )
                            })
                            .flatten()
                        {
                            // Adoption carries DSP memory only. Parameters need no
                            // work: the pool proved they already match, and every
                            // parameter the project does not name is still at the
                            // default the processor was built with.
                            Some(existing) => Ok(existing),
                            // Built with no parameters on purpose: they are applied
                            // leniently below, so one unknown id cannot fail
                            // instantiation and cost the whole effect.
                            None => RtPluginProcessor::builtin_with_media(
                                &effect.plugin_id().id,
                                project.meta().sample_rate(),
                                &BTreeMap::new(),
                                effect.latency_samples(),
                                &pad_media,
                            )
                            .map(Arc::new),
                        },
                    },
                    _ => Err(float_plugin::PluginError::NotFound(
                        effect.plugin_id().id.clone(),
                    )),
                };
                match processor {
                    Ok(processor) => {
                        let latency_samples = processor.latency_samples();
                        let timeline_midi_ledger = processor.is_instrument().then(|| {
                            pool.entries
                                .get(&effect.id())
                                .filter(|entry| Arc::ptr_eq(&entry.processor, &processor))
                                .and_then(|entry| {
                                    entry.timeline_midi_ledger.as_ref().map(Arc::clone)
                                })
                                .unwrap_or_else(|| Arc::new(TimelineMidiLedger::new()))
                        });
                        processors.push(CompiledProcessor {
                            instance_id: effect.id(),
                            plugin_id: effect.plugin_id().id.clone(),
                            bypassed: AtomicBool::new(!effect.enabled()),
                            latency_samples: std::sync::atomic::AtomicU32::new(latency_samples),
                            processor: CompiledProcessorKind::BuiltIn(processor),
                            timeline_midi_ledger,
                            meter: Some(Arc::new(crate::metering::InstanceMeterTap::new(
                                project.meta().sample_rate(),
                                effect.plugin_id().id == "float.eq",
                            ))),
                            previewed: AtomicBool::new(false),
                        });
                    }
                    Err(float_plugin::PluginError::InvalidState) => {
                        warnings.push(GraphCompileWarning {
                            code: "plugin_state_load_failed",
                            instance_id: effect.id(),
                        });
                        continue;
                    }
                    Err(_) => {
                        warnings.push(GraphCompileWarning {
                            code: "plugin_instantiate_failed",
                            instance_id: effect.id(),
                        });
                        continue;
                    }
                }
                if let Some(processor) = processors.last() {
                    // One rejected parameter must not cost the whole effect. Dropping
                    // the processor here turned a single bad value — a legacy project,
                    // a renamed parameter — into a silently bypassed effect. The
                    // parameter keeps its built-in default and the warning still
                    // surfaces (phase 0086).
                    let mut rejected = false;
                    for (parameter, value) in effect.params() {
                        if !processor.set_parameter_rt(None, parameter, *value, 0) {
                            rejected = true;
                        }
                    }
                    if rejected {
                        warnings.push(GraphCompileWarning {
                            code: "plugin_parameter_invalid",
                            instance_id: effect.id(),
                        });
                    }
                }
            }
            let hosted_chain = if hosted_specs.len() == enabled_effects.len() && clap_only {
                match self_clap_binary_path().and_then(|path| {
                    RetainedClapChain::load(
                        path,
                        project.meta().sample_rate(),
                        MAX_HOSTED_BLOCK_FRAMES,
                        MAX_HOSTED_EVENTS,
                        &hosted_specs,
                    )
                    .ok()
                }) {
                    Some(chain) => {
                        processors = hosted_processors;
                        Some(chain)
                    }
                    None => {
                        for effect in enabled_effects {
                            warnings.push(GraphCompileWarning {
                                code: "plugin_instantiate_failed",
                                instance_id: effect.id(),
                            });
                        }
                        processors.clear();
                        None
                    }
                }
            } else {
                None
            };
            let mut automation = Vec::new();
            let mut track_automation = Vec::new();
            for lane in track
                .automation()
                .iter()
                .filter(|lane| lane.state() == &AutomationLaneState::Active)
            {
                let mut points = lane
                    .points()
                    .iter()
                    .map(|point| CompiledAutomationPoint {
                        sample: point
                            .at
                            .resolve_to_sample(project.meta().tempo_map())
                            .get()
                            .max(0) as u64,
                        value: point.value,
                        curve: point.curve,
                    })
                    .collect::<Vec<_>>();
                points.sort_by_key(|point| point.sample);
                if points.is_empty() {
                    continue;
                }
                match lane.target() {
                    AutomationTarget::Plugin {
                        instance_id,
                        param_id,
                        ..
                    } => {
                        let Some(processor) = processors
                            .iter()
                            .position(|processor| processor.instance_id == *instance_id)
                        else {
                            continue;
                        };
                        if processors[processor].set_parameter_rt(
                            hosted_chain.as_ref(),
                            param_id,
                            points[0].value,
                            0,
                        ) {
                            automation.push(CompiledAutomation {
                                processor,
                                parameter: param_id.clone(),
                                values: CompiledAutomationValues::new(points),
                            });
                        }
                    }
                    AutomationTarget::TrackFader { track: target } if *target == track.id() => {
                        track_automation.push(CompiledTrackParam {
                            kind: CompiledTrackParamKind::Fader,
                            values: CompiledAutomationValues::new(points),
                        });
                    }
                    AutomationTarget::TrackPan { track: target } if *target == track.id() => {
                        track_automation.push(CompiledTrackParam {
                            kind: CompiledTrackParamKind::Pan,
                            values: CompiledAutomationValues::new(points),
                        });
                    }
                    AutomationTarget::TrackFader { .. } | AutomationTarget::TrackPan { .. } => {}
                }
            }
            let mut clips = Vec::new();
            let mut midi_notes = Vec::new();
            let mut midi_events = Vec::new();
            for clip in track.clips() {
                match &clip.content {
                    float_core::ClipContent::Audio(audio) => {
                        let buffer = media
                            .get(&audio.media_id)
                            .ok_or(GraphCompileError::MissingMedia(audio.media_id))?;
                        if buffer.sample_rate() != project.meta().sample_rate() {
                            return Err(GraphCompileError::SampleRateMismatch {
                                media: audio.media_id,
                                expected: project.meta().sample_rate(),
                                actual: buffer.sample_rate(),
                            });
                        }
                        let timeline_start = clip
                            .placement
                            .resolve_to_sample(project.meta().tempo_map())
                            .get();
                        let timeline_len = resolve_extent_samples(
                            clip.placement,
                            clip.extent,
                            project.meta().tempo_map(),
                        )?;
                        let mut source_start = usize::try_from(audio.source_start.get())
                            .map_err(|_| GraphCompileError::InvalidTimelineRange)?;
                        let mut source_len = usize::try_from(audio.source_len)
                            .map_err(|_| GraphCompileError::InvalidTimelineRange)?;
                        let factor = match audio.stretch {
                            StretchMode::None => 1.0,
                            StretchMode::Rate(factor) => factor,
                            StretchMode::FitMusicalLength => {
                                timeline_len as f64 / source_len.max(1) as f64
                            }
                        };
                        let precompiled = if audio.stretch == StretchMode::None
                            && audio.pitch_semitones.abs() < 1.0e-9
                        {
                            None
                        } else {
                            let source_identity = project
                                .pool()
                                .iter()
                                .find(|asset| asset.id() == audio.media_id)
                                .map(|asset| *blake3::hash(asset.hash().as_bytes()).as_bytes())
                                .unwrap_or_else(|| {
                                    *blake3::hash(audio.media_id.as_uuid().as_bytes()).as_bytes()
                                });
                            let key = PrecompileKey {
                                media: audio.media_id,
                                source_identity,
                                source_start,
                                source_len,
                                sample_rate: buffer.sample_rate(),
                                channels: buffer.channels(),
                                pitch_bits: audio.pitch_semitones.to_bits(),
                                duration_bits: factor.to_bits(),
                            };
                            let cached = self
                                .precompile_cache
                                .lock()
                                .ok()
                                .and_then(|mut cache| cache.get(key));
                            let rendered = if let Some(cached) = cached {
                                cached
                            } else {
                                let channels = usize::from(buffer.channels());
                                let mut source =
                                    Vec::with_capacity(source_len.saturating_mul(channels));
                                // Compilation is off the audio thread; mapped reads are safe here.
                                let mapped_samples = buffer.samples();
                                for frame in source_start..source_start.saturating_add(source_len) {
                                    let sample_start = frame.saturating_mul(channels);
                                    for channel in 0..channels {
                                        source.push(
                                            mapped_samples
                                                .get(sample_start.saturating_add(channel))
                                                .copied()
                                                .unwrap_or(0.0),
                                        );
                                    }
                                }
                                let rendered =
                                    Arc::new(float_dsp::pitch_shift_and_stretch_interleaved(
                                        &source,
                                        channels,
                                        audio.pitch_semitones,
                                        factor,
                                        float_dsp::WsolaQuality::High,
                                    ));
                                if let Ok(mut cache) = self.precompile_cache.lock() {
                                    cache.insert(key, Arc::clone(&rendered));
                                }
                                rendered
                            };
                            source_start = 0;
                            source_len = rendered.len() / usize::from(buffer.channels());
                            Some(rendered)
                        };
                        let fade_in = resolve_fade_samples(
                            clip.fades.fade_in,
                            clip.placement,
                            project.meta().tempo_map(),
                        )?;
                        let fade_out = resolve_fade_samples(
                            clip.fades.fade_out,
                            clip.placement,
                            project.meta().tempo_map(),
                        )?;
                        clips.push(CompiledClip {
                            id: clip.id,
                            timeline_start,
                            timeline_len,
                            source_start,
                            source_len,
                            buffer: buffer.clone(),
                            cursor: if precompiled.is_some() || buffer.is_resident() {
                                None
                            } else if let Some(reader) =
                                pool.clip_readers.get(&clip.id).filter(|reader| {
                                    reader.buffer.shares_storage_with(buffer)
                                        && reader.timeline_start == timeline_start
                                        && reader.timeline_len == timeline_len
                                        && reader.source_start == source_start
                                        && reader.source_len == source_len
                                        && reader.reversed == clip.reversed
                                        && reader.looped == audio.looped
                                })
                            {
                                Some(reader.cursor.clone())
                            } else {
                                let relative = pool
                                    .transport_sample
                                    .and_then(|sample| {
                                        usize::try_from(
                                            sample
                                                .saturating_sub(i64::from(
                                                    pool.track_delays
                                                        .get(&track.id())
                                                        .copied()
                                                        .unwrap_or(0),
                                                ))
                                                .saturating_sub(timeline_start),
                                        )
                                        .ok()
                                    })
                                    .unwrap_or(0);
                                let relative = if audio.looped && source_len != 0 {
                                    relative % source_len
                                } else {
                                    relative.min(source_len.saturating_sub(1))
                                };
                                let source_relative = if clip.reversed {
                                    source_len.saturating_sub(1).saturating_sub(relative)
                                } else {
                                    relative
                                };
                                Some(
                                    buffer
                                        .cursor(
                                            source_start.saturating_add(source_relative),
                                            clip.reversed,
                                        )
                                        .map_err(|_| GraphCompileError::MediaReadAhead)?,
                                )
                            },
                            precompiled,
                            channels: buffer.channels(),
                            gain_bits: AtomicU32::new(db_to_gain(clip.gain.get()).to_bits()),
                            fade_in,
                            fade_out,
                            muted: std::sync::atomic::AtomicBool::new(clip.muted),
                            reversed: std::sync::atomic::AtomicBool::new(clip.reversed),
                            looped: audio.looped,
                        });
                    }
                    float_core::ClipContent::Midi(midi) => {
                        compile_midi_notes(
                            clip.id,
                            clip.placement,
                            midi,
                            clip.muted,
                            project.meta().tempo_map(),
                            &mut midi_notes,
                        )?;
                        compile_midi_events(
                            clip.id,
                            clip.placement,
                            midi,
                            clip.muted,
                            project.meta().tempo_map(),
                            &mut midi_events,
                        )?;
                    }
                }
            }
            let chain_latency = hosted_chain.as_ref().map_or_else(
                || {
                    processors
                        .iter()
                        .map(CompiledProcessor::latency_samples)
                        .sum()
                },
                RetainedClapChain::latency_samples,
            );
            let instrument_processors: Vec<usize> = processors
                .iter()
                .enumerate()
                .filter_map(|(index, processor)| processor.is_instrument().then_some(index))
                .collect();
            let external_midi_processors: Vec<usize> = processors
                .iter()
                .enumerate()
                .filter_map(|(index, processor)| {
                    matches!(
                        &processor.processor,
                        CompiledProcessorKind::Hosted { .. }
                            | CompiledProcessorKind::SandboxGain(_)
                    )
                    .then_some(index)
                })
                .collect();
            let timeline_midi_ledgers = processors
                .iter()
                .map(|processor| processor.timeline_midi_ledger.clone())
                .collect();
            // Note-off order differs from the note-on sort order. Precompute a
            // separate end-sample index so the audio callback can find only
            // the notes ending at this sample instead of scanning the song.
            let mut midi_note_off_indices = (0..midi_notes.len()).collect::<Vec<_>>();
            midi_note_off_indices.sort_by_key(|&index| (midi_notes[index].end_sample, index));
            // Only a plug-in that generates audio from notes replaces the
            // track's built-in preview tone. Treating every MIDI-capable
            // processor as a sound source silenced a MIDI track whose chain was
            // just an effect listening for controllers, which is what a VST3
            // effect with an event input bus looks like.
            let has_external_instrument = processors.iter().any(|processor| {
                matches!(
                    &processor.processor,
                    CompiledProcessorKind::SandboxGain(chain) if chain.is_instrument()
                )
            });
            let staged = build_staged_chain(&processors, block_frames);
            tracks.push(CompiledTrack {
                staged,
                input_lag: AtomicU32::new(0),
                route_tap: None,
                has_external_instrument,
                chain_latency: std::sync::atomic::AtomicU32::new(chain_latency),
                id: track.id(),
                kind: track.kind(),
                clips,
                midi_notes,
                midi_note_off_indices,
                midi_events,
                sample_rate: project.meta().sample_rate(),
                processors,
                instrument_processors,
                live_notes: (0..TIMELINE_MIDI_NOTE_STATES)
                    .map(|_| AtomicU16::new(0))
                    .collect::<Vec<_>>()
                    .into_boxed_slice(),
                live_midi_reset: AtomicU8::new(0),
                live_builtin_reset_done: AtomicBool::new(false),
                pending_builtin_midi_reset: AtomicBool::new(false),
                live_reset_controls: (0..external_midi_processors.len())
                    .map(|_| AtomicU8::new(0))
                    .collect::<Vec<_>>()
                    .into_boxed_slice(),
                external_midi_processors,
                timeline_midi_ledgers,
                resume_after_stop: AtomicBool::new(false),
                pending_external_midi_reset: AtomicBool::new(false),
                automation,
                track_automation,
                hosted_chain,
                compensated_delay: std::sync::atomic::AtomicU32::new(0),
                gain_db_bits: AtomicU64::new(track.volume().get().to_bits()),
                pan_bits: AtomicU64::new(track.pan().get().to_bits()),
                current_gain_db_bits: AtomicU64::new(track.volume().get().to_bits()),
                current_pan_bits: AtomicU64::new(track.pan().get().to_bits()),
                mix_ramp_remaining: AtomicU32::new(0),
                peak_left_bits: std::sync::atomic::AtomicU32::new(0),
                peak_right_bits: std::sync::atomic::AtomicU32::new(0),
                mute: AtomicBool::new(track.mute()),
                audible_by_solo: AtomicBool::new(
                    !matches!(track.kind(), TrackKind::Audio | TrackKind::Midi)
                        || !any_solo
                        || track.solo(),
                ),
                last_midi_sample: AtomicI64::new(i64::MIN),
            });
        }
        let maximum_latency = tracks
            .iter()
            .map(|track| track.chain_latency.load(Ordering::Acquire))
            .max()
            .unwrap_or(0);
        for track in &mut tracks {
            let chain_lat = track.chain_latency.load(Ordering::Acquire);
            track
                .compensated_delay
                .store(maximum_latency.saturating_sub(chain_lat), Ordering::Release);
        }
        let sends = project
            .mixer()
            .sends()
            .iter()
            .filter(|send| send.source_output.is_none() && send.destination_input.is_none())
            .filter_map(|send| {
                let source = tracks.iter().position(|track| track.id == send.source)?;
                let destination = tracks
                    .iter()
                    .position(|track| track.id == send.destination)?;
                if !matches!(
                    tracks[source].kind,
                    TrackKind::Audio | TrackKind::Midi | TrackKind::Bus
                ) || tracks[destination].kind != TrackKind::Bus
                {
                    return None;
                }
                Some(CompiledSend {
                    source,
                    destination,
                    gain: db_to_gain(send.gain.get()),
                    enabled: send.enabled,
                    pre_fader: send.pre_fader,
                })
            })
            .collect::<Vec<_>>();
        let port_routes = compile_port_routes(project, &tracks, &mut warnings);
        for route in &port_routes {
            let track = &mut tracks[route.source_track];
            if track.route_tap.is_none() {
                track.route_tap = Some(RouteTap::new());
            }
        }
        let kinds = tracks.iter().map(|track| track.kind).collect::<Vec<_>>();
        let edges = sends
            .iter()
            .filter(|send| send.enabled)
            .map(|send| (send.source, send.destination))
            .chain(
                port_routes
                    .iter()
                    .filter(|route| route.enabled)
                    .map(|route| (route.source_track, route.destination_track)),
            )
            .collect::<Vec<_>>();
        let track_order = crate::bus_stage::plan_track_order(&kinds, &edges)?;
        let sample_rate = project.meta().sample_rate();
        let accent_click = Arc::new(generate_click_buffer(1000.0, 0.05, sample_rate));
        let normal_click = Arc::new(generate_click_buffer(500.0, 0.05, sample_rate));
        let master = project
            .mixer()
            .master_track()
            .and_then(|id| tracks.iter().position(|track| track.id == id))
            .or_else(|| {
                tracks
                    .iter()
                    .position(|track| track.kind == TrackKind::Master)
            });
        let track_output_scratch = tracks
            .iter()
            .map(|_| {
                (0..MAX_HOSTED_BLOCK_FRAMES)
                    .map(|_| AtomicStereoSample::default())
                    .collect()
            })
            .collect();
        let track_pre_fader_scratch = tracks
            .iter()
            .map(|_| {
                (0..MAX_HOSTED_BLOCK_FRAMES)
                    .map(|_| AtomicStereoSample::default())
                    .collect()
            })
            .collect();
        let graph = CompiledGraph {
            generation,
            parameter_revision: AtomicU64::new(0),
            last_rendered_timeline_sample: AtomicI64::new(i64::MIN),
            tracks,
            sends,
            port_routes,
            track_order,
            block_frames,
            master,
            master_meter: Arc::new(crate::metering::MasterMeter::new(sample_rate)),
            track_output_scratch,
            track_pre_fader_scratch,
            warnings,
            drop_audit: Arc::new(AtomicBool::new(false)),
            tempo_map: project.meta().tempo_map().clone(),
            meter_map: project.meta().meter_map().clone(),
            sample_rate,
            loop_region: project.loop_region(),
            note_chase_enabled: AtomicBool::new(true),
            timeline_idle: AtomicBool::new(false),
            timeline_release_pending: AtomicBool::new(false),
            accent_click,
            normal_click,
        };
        graph.resolve_route_delays();
        let mut graph = graph;
        let uncompensated = graph
            .port_routes
            .iter()
            .filter(|route| route.uncompensated.load(Ordering::Acquire))
            .map(|route| route.warning_instance)
            .collect::<Vec<_>>();
        graph.warnings.extend(
            uncompensated
                .into_iter()
                .map(|instance_id| GraphCompileWarning {
                    code: "plugin_bus_route_latency_uncompensated",
                    instance_id,
                }),
        );
        Ok(graph)
    }
}

fn generate_click_buffer(frequency: f32, duration_secs: f32, sample_rate: u32) -> Vec<f32> {
    let num_samples = (duration_secs * sample_rate as f32) as usize;
    let mut buffer = Vec::with_capacity(num_samples * 2);
    for i in 0..num_samples {
        let t = i as f32 / sample_rate as f32;
        let envelope = 1.0 - (t / duration_secs);
        let sample = (2.0 * std::f32::consts::PI * frequency * t).sin() * envelope;
        buffer.push(sample); // L
        buffer.push(sample); // R
    }
    buffer
}

/// Sandbox parameter metadata keyed by effect instance.
pub type PluginParameterMap =
    std::collections::HashMap<InstanceId, Vec<float_plugin_sandbox::SandboxParameterInfo>>;

/// Prebuilt Phase 0 RT graph. It performs no allocation, locking, lookup, or I/O.
pub struct CompiledGraph {
    generation: u64,
    parameter_revision: AtomicU64,
    last_rendered_timeline_sample: AtomicI64,
    tracks: Vec<CompiledTrack>,
    sends: Vec<CompiledSend>,
    /// Sends with at least one plug-in bus endpoint.
    port_routes: Vec<CompiledPortRoute>,
    /// Audio, MIDI and bus tracks with every routing source before its destination.
    track_order: Vec<usize>,
    /// Largest block handed to a sandboxed plug-in in one call.
    block_frames: usize,
    master: Option<usize>,
    master_meter: Arc<crate::metering::MasterMeter>,
    track_output_scratch: Vec<Vec<AtomicStereoSample>>,
    track_pre_fader_scratch: Vec<Vec<AtomicStereoSample>>,
    warnings: Vec<GraphCompileWarning>,
    drop_audit: Arc<AtomicBool>,
    pub(crate) tempo_map: TempoMap,
    pub(crate) meter_map: MeterMap,
    pub(crate) sample_rate: u32,
    pub(crate) loop_region: float_core::LoopRegion,
    note_chase_enabled: AtomicBool,
    /// Set while the transport is stopped: the timeline contributes nothing but
    /// instruments and effects keep running, so an auditioned note is heard and
    /// a tail rings out instead of being cut off.
    timeline_idle: AtomicBool,
    /// Set on the playing-to-idle edge until every timeline-owned MIDI release
    /// has entered its processor queue. Failed bounded-queue writes are retried.
    timeline_release_pending: AtomicBool,
    pub(crate) accent_click: Arc<Vec<f32>>,
    pub(crate) normal_click: Arc<Vec<f32>>,
}

#[derive(Clone, Copy)]
pub(crate) struct TransportRenderContext {
    pub(crate) playing: bool,
    pub(crate) recording: bool,
    pub(crate) loop_enabled: bool,
    pub(crate) loop_start: u64,
    pub(crate) loop_end: u64,
    pub(crate) timeline_epoch: u64,
}

#[derive(Clone, Copy)]
struct SourceRenderMode {
    idle: bool,
    offline: bool,
}

impl CompiledGraph {
    /// Returns whether an active processor parameter can be touched without changing latency.
    pub fn automation_parameter_is_latency_safe(
        &self,
        instance: InstanceId,
        parameter: &str,
    ) -> bool {
        self.tracks
            .iter()
            .find_map(|track| {
                track
                    .processors
                    .iter()
                    .find(|processor| processor.instance_id == instance)
                    .map(|processor| !processor.parameter_affects_latency(parameter))
            })
            .unwrap_or(false)
    }

    /// Plug-in roles resolved by built-ins or the sandbox READY handshake.
    /// This control-side query never runs on the audio callback.
    pub(crate) fn resolved_plugin_roles(&self) -> Vec<(InstanceId, bool)> {
        self.tracks
            .iter()
            .flat_map(|track| &track.processors)
            .filter_map(|processor| {
                let instrument = match &processor.processor {
                    CompiledProcessorKind::BuiltIn(plugin) => plugin.is_instrument(),
                    CompiledProcessorKind::SandboxGain(chain) => chain.is_instrument(),
                    _ => return None,
                };
                Some((processor.instance_id, instrument))
            })
            .collect()
    }

    /// Returns the negotiated bus layouts for every hosted sandbox instance.
    ///
    /// The descriptors are cloned on the control side; the audio callback never
    /// performs discovery or allocates metadata. Missing native descriptors are
    /// intentionally absent rather than represented as a guessed bus zero.
    pub fn plugin_bus_descriptors(&self) -> HashMap<InstanceId, PluginBusDescriptor> {
        self.tracks
            .iter()
            .flat_map(|track| track.processors.iter())
            .filter_map(|processor| {
                let CompiledProcessorKind::SandboxGain(chain) = &processor.processor else {
                    return None;
                };
                let inputs = chain
                    .input_bus_descriptors()
                    .iter()
                    .map(plugin_bus_info)
                    .collect();
                let outputs = chain
                    .output_bus_descriptors()
                    .iter()
                    .map(plugin_bus_info)
                    .collect();
                Some((
                    processor.instance_id,
                    PluginBusDescriptor {
                        inputs,
                        outputs,
                        latency_samples: sandbox_latency(chain, self.block_frames),
                    },
                ))
            })
            .collect()
    }

    pub(crate) fn inherit_master_meter(&mut self, previous: &Self) {
        if self.sample_rate == previous.sample_rate {
            self.master_meter = Arc::clone(&previous.master_meter);
        }
    }

    /// Returns the monotonically increasing Service compilation generation.
    pub const fn generation(&self) -> u64 {
        self.generation
    }

    /// Returns the control-side parameter revision observed by the RT processor.
    pub(crate) fn parameter_revision(&self) -> u64 {
        self.parameter_revision.load(Ordering::Acquire)
    }

    /// Applies only the effect parameters named by the committed command batch.
    ///
    /// This avoids re-sending every parameter in every plug-in whenever one knob changes.
    pub(crate) fn update_effect_parameters(&self, updates: &[(InstanceId, String, f64)]) -> bool {
        for (instance, parameter, value) in updates {
            let Some((track, processor)) = self.tracks.iter().find_map(|track| {
                track
                    .processors
                    .iter()
                    .find(|processor| processor.instance_id == *instance)
                    .map(|processor| (track, processor))
            }) else {
                return false;
            };
            if !processor.set_parameter_rt(track.hosted_chain.as_ref(), parameter, *value, 0) {
                return false;
            }
        }
        if !updates.is_empty() {
            self.resolve_pdc();
            self.parameter_revision.fetch_add(1, Ordering::AcqRel);
        }
        true
    }

    /// Resolves an edit to a live RT target without writing processors or queues.
    pub(crate) fn queued_parameter_target(
        &self,
        instance: InstanceId,
        parameter: &str,
    ) -> Option<crate::event::RtPluginParameter> {
        use crate::event::RtPluginParameter;
        let processor = self
            .tracks
            .iter()
            .flat_map(|track| &track.processors)
            .find(|processor| processor.instance_id == instance)?;
        match &processor.processor {
            CompiledProcessorKind::BuiltIn(plugin) => {
                plugin
                    .parameters()
                    .iter()
                    .find(|metadata| metadata.id == parameter)?;
                RtPluginParameter::from_builtin_id(parameter)
            }
            CompiledProcessorKind::Hosted { kind, .. } => kind
                .parameter_id(parameter)
                .map(RtPluginParameter::ClapParamId),
            CompiledProcessorKind::SandboxGain(_) => {
                let id = if parameter == "gain" {
                    0
                } else {
                    parameter
                        .strip_prefix("vst3:")
                        .or_else(|| parameter.strip_prefix("au:"))
                        .unwrap_or(parameter)
                        .parse()
                        .ok()?
                };
                // Both sandbox backends consume the same numeric event address.
                Some(RtPluginParameter::Vst3ParamId(id))
            }
        }
    }

    pub(crate) fn can_set_effect_enabled(&self, updates: &[(InstanceId, bool)]) -> bool {
        updates.iter().all(|(instance, _)| {
            self.tracks.iter().any(|track| {
                track.hosted_chain.is_none()
                    && track
                        .processors
                        .iter()
                        .any(|processor| processor.instance_id == *instance)
            })
        })
    }

    /// Toggles effect bypass in place, without rebuilding or republishing the graph.
    ///
    /// Returns false when any target has no bypassable processor in this graph — a
    /// hosted CLAP chain, or a backend whose disabled effects are not instantiated —
    /// so the caller can fall back to a full recompile.
    pub(crate) fn set_effect_enabled(&self, updates: &[(InstanceId, bool)]) -> bool {
        for (instance, enabled) in updates {
            let Some((track, processor)) = self.tracks.iter().find_map(|track| {
                track
                    .processors
                    .iter()
                    .find(|processor| processor.instance_id == *instance)
                    .map(|processor| (track, processor))
            }) else {
                return false;
            };
            if track.hosted_chain.is_some() {
                return false;
            }
            processor.set_bypassed(!enabled);
        }
        if !updates.is_empty() {
            self.resolve_pdc();
            self.parameter_revision.fetch_add(1, Ordering::AcqRel);
        }
        true
    }

    /// Collects this graph's built-in processors so the next compile can adopt them.
    ///
    /// `live_project` must be the committed project these processors are rendering.
    /// Its parameters are what they currently hold, so the pool can offer each
    /// processor only to a compile that would write those same values back — see
    /// [`BuiltinProcessorPool`].
    pub fn builtin_processor_pool(&self, live_project: &Project) -> BuiltinProcessorPool {
        let mut live_params = HashMap::new();
        let mut live_media = HashMap::new();
        for track in live_project.tracks() {
            for effect in track.chain().iter() {
                live_media.insert(effect.id(), effect.media_slots().to_vec());
                // A state blob and an automation lane both drive parameters that the
                // project's map does not describe, so what the processor holds cannot
                // be predicted from it.
                let predictable = effect.state_ref().is_none()
                    && !has_active_plugin_automation(track, effect.id());
                live_params.insert(effect.id(), predictable.then(|| effect.params().clone()));
            }
        }
        let mut entries = HashMap::new();
        for track in &self.tracks {
            for processor in &track.processors {
                if let CompiledProcessorKind::BuiltIn(builtin) = &processor.processor
                    && !processor.previewed.load(Ordering::Acquire)
                {
                    entries.insert(
                        processor.instance_id,
                        PooledProcessor {
                            plugin_id: processor.plugin_id.clone(),
                            sample_rate: self.sample_rate,
                            live_params: live_params
                                .remove(&processor.instance_id)
                                .unwrap_or_default(),
                            media_slots: live_media
                                .remove(&processor.instance_id)
                                .unwrap_or_default(),
                            processor: Arc::clone(builtin),
                            timeline_midi_ledger: processor
                                .timeline_midi_ledger
                                .as_ref()
                                .map(Arc::clone),
                        },
                    );
                }
            }
        }
        let mut foreign = HashMap::new();
        for track in &self.tracks {
            for processor in &track.processors {
                if let CompiledProcessorKind::SandboxGain(chain) = &processor.processor
                    && let Some(effect) = live_project
                        .tracks()
                        .iter()
                        .flat_map(|track| track.chain())
                        .find(|effect| effect.id() == processor.instance_id)
                {
                    foreign.insert(
                        processor.instance_id,
                        PooledForeignProcessor {
                            effect: effect.clone(),
                            sample_rate: self.sample_rate,
                            processor: Arc::clone(chain),
                            timeline_midi_ledger: processor
                                .timeline_midi_ledger
                                .as_ref()
                                .map(Arc::clone)
                                .expect("foreign MIDI processors have a timeline ledger"),
                        },
                    );
                }
            }
        }
        let clip_readers = self
            .tracks
            .iter()
            .flat_map(|track| &track.clips)
            .filter_map(|clip| {
                clip.cursor.as_ref().map(|cursor| {
                    (
                        clip.id,
                        PooledClipReader {
                            buffer: clip.buffer.clone(),
                            cursor: cursor.clone(),
                            timeline_start: clip.timeline_start,
                            timeline_len: clip.timeline_len,
                            source_start: clip.source_start,
                            source_len: clip.source_len,
                            reversed: clip.reversed.load(Ordering::Acquire),
                            looped: clip.looped,
                        },
                    )
                })
            })
            .collect();
        let sample = self.last_rendered_timeline_sample.load(Ordering::Acquire);
        BuiltinProcessorPool {
            entries,
            foreign,
            clip_readers,
            transport_sample: (sample != i64::MIN).then_some(sample),
            track_delays: self
                .tracks
                .iter()
                .map(|track| (track.id, track.compensated_delay.load(Ordering::Acquire)))
                .collect(),
            allow_foreign_mutable_updates: false,
        }
    }

    /// Returns bypass and offline loading warnings for this graph.
    pub fn warnings(&self) -> &[GraphCompileWarning] {
        &self.warnings
    }

    /// Isolated foreign processors for control-side offline preparation.
    pub(crate) fn offline_processors(
        &self,
        master_sum_target: Option<usize>,
    ) -> Vec<(InstanceId, Arc<SandboxGainChain>)> {
        self.tracks
            .iter()
            .enumerate()
            .filter(|(index, _)| {
                self.track_reaches_master_target(*index, master_sum_target, self.tracks.len())
            })
            .flat_map(|(_, track)| &track.processors)
            .filter_map(|processor| match &processor.processor {
                CompiledProcessorKind::SandboxGain(chain) if !processor.is_bypassed() => {
                    Some((processor.instance_id, Arc::clone(chain)))
                }
                _ => None,
            })
            .collect()
    }

    pub(crate) fn add_offline_loading_warnings(&mut self, instances: &[InstanceId]) {
        self.warnings
            .extend(instances.iter().map(|instance_id| GraphCompileWarning {
                code: "plugin_load_readiness_unverified",
                instance_id: *instance_id,
            }));
    }

    /// Applies graph-shape-invariant project parameters through RT-safe atomics.
    pub(crate) fn update_parameters(&self, project: &Project) -> bool {
        if self.tracks.len() != project.tracks().len() {
            return false;
        }
        let any_solo = project.tracks().iter().any(float_core::Track::solo);
        for (compiled, track) in self.tracks.iter().zip(project.tracks()) {
            if compiled.id != track.id() || compiled.clips.len() != track.clips().len() {
                return false;
            }
            compiled
                .gain_db_bits
                .store(track.volume().get().to_bits(), Ordering::Release);
            compiled
                .pan_bits
                .store(track.pan().get().to_bits(), Ordering::Release);
            let mix_changed = track.volume().get()
                != f64::from_bits(compiled.current_gain_db_bits.load(Ordering::Acquire))
                || track.pan().get()
                    != f64::from_bits(compiled.current_pan_bits.load(Ordering::Acquire));
            compiled.mix_ramp_remaining.store(
                if mix_changed {
                    mix_ramp_samples(compiled.sample_rate)
                } else {
                    0
                },
                Ordering::Release,
            );
            compiled.mute.store(track.mute(), Ordering::Release);
            compiled.audible_by_solo.store(
                !matches!(track.kind(), TrackKind::Audio | TrackKind::Midi)
                    || !any_solo
                    || track.solo(),
                Ordering::Release,
            );
            for (compiled_clip, clip) in compiled.clips.iter().zip(track.clips()) {
                if compiled_clip.id != clip.id {
                    return false;
                }
                compiled_clip
                    .gain_bits
                    .store(db_to_gain(clip.gain.get()).to_bits(), Ordering::Release);
                compiled_clip.muted.store(clip.muted, Ordering::Release);
                compiled_clip
                    .reversed
                    .store(clip.reversed, Ordering::Release);
            }
            for compiled_note in &compiled.midi_notes {
                if let Some(clip) = track.clips().iter().find(|c| c.id == compiled_note.clip_id) {
                    compiled_note.muted.store(clip.muted, Ordering::Release);
                }
            }
            for compiled_event in &compiled.midi_events {
                if let Some(clip) = track
                    .clips()
                    .iter()
                    .find(|c| c.id == compiled_event.clip_id)
                {
                    compiled_event.muted.store(clip.muted, Ordering::Release);
                }
            }
            for effect in track.chain() {
                let Some(processor) = compiled
                    .processors
                    .iter()
                    .find(|processor| processor.instance_id == effect.id())
                else {
                    // An enabled effect with neither a processor nor a degrade warning
                    // means this graph no longer matches the project shape.
                    if effect.enabled()
                        && !self
                            .warnings
                            .iter()
                            .any(|warning| warning.instance_id == effect.id())
                    {
                        return false;
                    }
                    continue;
                };
                processor.set_bypassed(!effect.enabled());
                for (parameter, value) in effect.params() {
                    if !processor.set_parameter_rt(
                        compiled.hosted_chain.as_ref(),
                        parameter,
                        *value,
                        0,
                    ) {
                        return false;
                    }
                }
            }
        }
        self.resolve_pdc();
        self.parameter_revision.fetch_add(1, Ordering::AcqRel);
        true
    }

    /// Returns whether track/clip mix values can be copied without rebuilding this graph.
    ///
    /// This deliberately checks only the structure needed by mix updates. Callers must
    /// classify the CommandBus edit as a mix-only transaction before using this guard.
    pub(crate) fn can_update_mix_parameters(&self, project: &Project) -> bool {
        self.tracks.len() == project.tracks().len()
            && self
                .tracks
                .iter()
                .zip(project.tracks())
                .all(|(compiled, track)| {
                    let audio_clips = track
                        .clips()
                        .iter()
                        .filter(|clip| matches!(&clip.content, ClipContent::Audio(_)));
                    compiled.id == track.id()
                        && compiled.kind == track.kind()
                        && compiled.clips.len()
                            == track
                                .clips()
                                .iter()
                                .filter(|clip| matches!(&clip.content, ClipContent::Audio(_)))
                                .count()
                        && compiled
                            .clips
                            .iter()
                            .zip(audio_clips)
                            .all(|(compiled_clip, clip)| compiled_clip.id == clip.id)
                })
    }

    /// Applies only track/clip mix values, leaving every plug-in parameter queue untouched.
    ///
    /// The complete graph shape is checked before the first atomic write, so a failed
    /// preflight cannot leave a partially updated live graph.
    pub(crate) fn update_mix_parameters(&self, project: &Project) -> bool {
        if !self.can_update_mix_parameters(project) {
            return false;
        }
        let any_solo = project.tracks().iter().any(|track| {
            matches!(track.kind(), TrackKind::Audio | TrackKind::Midi) && track.solo()
        });
        for (compiled, track) in self.tracks.iter().zip(project.tracks()) {
            compiled
                .gain_db_bits
                .store(track.volume().get().to_bits(), Ordering::Release);
            compiled
                .pan_bits
                .store(track.pan().get().to_bits(), Ordering::Release);
            let mix_changed = track.volume().get()
                != f64::from_bits(compiled.current_gain_db_bits.load(Ordering::Acquire))
                || track.pan().get()
                    != f64::from_bits(compiled.current_pan_bits.load(Ordering::Acquire));
            compiled.mix_ramp_remaining.store(
                if mix_changed {
                    mix_ramp_samples(compiled.sample_rate)
                } else {
                    0
                },
                Ordering::Release,
            );
            compiled.mute.store(track.mute(), Ordering::Release);
            compiled.audible_by_solo.store(
                !matches!(track.kind(), TrackKind::Audio | TrackKind::Midi)
                    || !any_solo
                    || track.solo(),
                Ordering::Release,
            );
            for (compiled_clip, clip) in compiled.clips.iter().zip(
                track
                    .clips()
                    .iter()
                    .filter(|clip| matches!(&clip.content, ClipContent::Audio(_))),
            ) {
                compiled_clip
                    .gain_bits
                    .store(db_to_gain(clip.gain.get()).to_bits(), Ordering::Release);
            }
        }
        self.parameter_revision.fetch_add(1, Ordering::AcqRel);
        true
    }

    #[cfg(test)]
    pub(crate) fn track_mix_gain_for_test(&self, track_id: TrackId) -> Option<f64> {
        self.tracks
            .iter()
            .find(|track| track.id == track_id)
            .map(|track| f64::from_bits(track.gain_db_bits.load(Ordering::Acquire)))
    }

    /// Updates one live track target without touching project state or graph shape.
    pub(crate) fn preview_track_param(
        &self,
        track_id: TrackId,
        value: &float_core::TrackParam,
    ) -> bool {
        let Some(track) = self.tracks.iter().find(|track| track.id == track_id) else {
            return false;
        };
        match value {
            float_core::TrackParam::Volume(volume) => track
                .gain_db_bits
                .store(volume.get().to_bits(), Ordering::Release),
            float_core::TrackParam::Pan(pan) => {
                track.pan_bits.store(pan.get().to_bits(), Ordering::Release)
            }
            float_core::TrackParam::Mute(mute) => track.mute.store(*mute, Ordering::Release),
            float_core::TrackParam::Solo(_) => return false,
        }
        if matches!(
            value,
            float_core::TrackParam::Volume(_) | float_core::TrackParam::Pan(_)
        ) {
            track
                .mix_ramp_remaining
                .store(mix_ramp_samples(track.sample_rate), Ordering::Release);
        }
        true
    }

    /// Polls non-RT sandbox process state and returns health for UI/API surfacing.
    pub fn plugin_health(&self) -> Vec<PluginHealthSnapshot> {
        let mut health = Vec::new();
        for warning in &self.warnings {
            if matches!(
                warning.code,
                "plugin_unavailable" | "plugin_instantiate_failed" | "plugin_state_load_failed"
            ) {
                health.push(PluginHealthSnapshot {
                    instance_id: warning.instance_id,
                    health: PluginHealth::Unavailable,
                    reason: Some(warning.code.to_owned()),
                    latency_clamped: false,
                    raw_latency: 0,
                    underruns: 0,
                });
            }
        }
        let mut latency_changed = false;
        for track in &self.tracks {
            for processor in &track.processors {
                if let CompiledProcessorKind::SandboxGain(chain) = &processor.processor {
                    let health_state = chain.poll_health();
                    let is_clamped = chain.is_latency_clamped();
                    let raw_lat = chain.raw_latency_samples();
                    health.push(PluginHealthSnapshot {
                        instance_id: processor.instance_id,
                        health: health_state,
                        reason: match health_state {
                            PluginHealth::Available => None,
                            PluginHealth::BypassedUnhealthy => {
                                Some("plugin_heartbeat_stale".to_owned())
                            }
                            PluginHealth::Crashed => Some("plugin_child_exited_or_hung".to_owned()),
                            PluginHealth::IntentionallyClosed => {
                                Some("plugin_intentionally_closed".to_owned())
                            }
                            PluginHealth::Unavailable => Some("plugin_unavailable".to_owned()),
                        },
                        latency_clamped: is_clamped,
                        raw_latency: raw_lat,
                        underruns: chain.underrun_count(),
                    });
                    let current_lat = processor.latency_samples.load(Ordering::Acquire);
                    let dynamic_lat = sandbox_latency(chain, self.block_frames);
                    if current_lat != dynamic_lat {
                        processor
                            .latency_samples
                            .store(dynamic_lat, Ordering::Release);
                        latency_changed = true;
                    }
                }
            }
        }
        if latency_changed {
            self.resolve_pdc();
        }
        health
    }

    /// Kills one sandbox child process for crash-containment regression tests.
    #[doc(hidden)]
    pub fn kill_sandbox_child_for_test(&self, instance_id: InstanceId) -> bool {
        for track in &self.tracks {
            for processor in &track.processors {
                if processor.instance_id == instance_id
                    && let CompiledProcessorKind::SandboxGain(chain) = &processor.processor
                {
                    chain.kill_child_for_test();
                    return true;
                }
            }
        }
        false
    }

    /// Re-calculates and updates delay compensation offsets for all tracks.
    pub fn resolve_pdc(&self) {
        for track in &self.tracks {
            let lat = if let Some(chain) = &track.hosted_chain {
                chain.latency_samples()
            } else {
                track
                    .processors
                    .iter()
                    .filter(|p| !p.is_bypassed())
                    .map(|p| p.latency_samples())
                    .sum()
            };
            track.chain_latency.store(lat, Ordering::Release);
        }
        let maximum_latency = self
            .tracks
            .iter()
            .map(|track| track.chain_latency.load(Ordering::Acquire))
            .max()
            .unwrap_or(0);
        for track in &self.tracks {
            let chain_lat = track.chain_latency.load(Ordering::Acquire);
            track
                .compensated_delay
                .store(maximum_latency.saturating_sub(chain_lat), Ordering::Release);
        }
        self.resolve_route_delays();
    }

    /// Aligns every plug-in bus route with its destination from current latencies.
    ///
    /// A signal's lag is how far behind the timeline it runs. Each track's input
    /// lag is the smallest value that lets every route into it arrive no later
    /// than its insertion point (a longest path in routing order). The common
    /// output lag is the largest input lag plus chain latency. Tracks that feed
    /// routes keep their minimal source lag and delay their published output up
    /// to the common lag; every other track shifts its source as before. Route
    /// delays then fill the remaining difference, so they are never negative
    /// unless a bus input forces it, which is flagged. Runs without allocation,
    /// so an RT latency change may call it.
    fn resolve_route_delays(&self) {
        if self.port_routes.is_empty() {
            return;
        }
        self.assign_input_lags(0);
        let common = self.common_output_lag();
        self.assign_input_lags(common);
        let common = self.common_output_lag();
        for track in &self.tracks {
            let chain = track.chain_latency.load(Ordering::Acquire);
            let minimal = track.input_lag.load(Ordering::Acquire);
            match track.kind {
                TrackKind::Audio | TrackKind::Midi => {
                    let source_lag = if track.route_tap.is_some() {
                        minimal
                    } else {
                        common.saturating_sub(chain).max(minimal)
                    };
                    track.compensated_delay.store(source_lag, Ordering::Release);
                    track.input_lag.store(source_lag, Ordering::Release);
                    if let Some(tap) = &track.route_tap {
                        let delay = common.saturating_sub(source_lag.saturating_add(chain));
                        tap.pre_delay.set_delay(delay);
                        tap.post_delay.set_delay(delay);
                    }
                }
                TrackKind::Bus => {
                    if let Some(tap) = &track.route_tap {
                        let delay = common.saturating_sub(minimal.saturating_add(chain));
                        tap.pre_delay.set_delay(delay);
                        tap.post_delay.set_delay(delay);
                    }
                }
                TrackKind::Master => {}
            }
        }
        for route in &self.port_routes {
            let source = self.route_source_lag(route);
            let destination_track = &self.tracks[route.destination_track];
            let destination = destination_track
                .input_lag
                .load(Ordering::Acquire)
                .saturating_add(match route.destination {
                    RouteDestination::TrackInput => 0,
                    RouteDestination::Stage { processor, .. } => {
                        chain_prefix_latency(destination_track, processor)
                    }
                });
            route
                .uncompensated
                .store(destination < source, Ordering::Release);
            route.delay.set_delay(destination.saturating_sub(source));
        }
    }

    /// Stores each track's minimal input lag in routing order.
    ///
    /// `send_lag` is the lag at which ordinary sends arrive at a bus, which is
    /// the common output lag once it is known.
    fn assign_input_lags(&self, send_lag: u32) {
        for &track_index in &self.track_order {
            let track = &self.tracks[track_index];
            let mut lag = 0_u32;
            if track.kind == TrackKind::Bus
                && self
                    .sends
                    .iter()
                    .any(|send| send.enabled && send.destination == track_index)
            {
                lag = send_lag;
            }
            for route in self
                .port_routes
                .iter()
                .filter(|route| route.enabled && route.destination_track == track_index)
            {
                let source = self.route_source_lag(route);
                let needed = match route.destination {
                    RouteDestination::TrackInput => source,
                    RouteDestination::Stage { processor, .. } => {
                        source.saturating_sub(chain_prefix_latency(track, processor))
                    }
                };
                lag = lag.max(needed);
            }
            track.input_lag.store(lag, Ordering::Release);
        }
    }

    /// Largest lag at which any track's chain output is ready.
    fn common_output_lag(&self) -> u32 {
        self.tracks
            .iter()
            .map(|track| {
                let chain = track.chain_latency.load(Ordering::Acquire);
                match track.kind {
                    TrackKind::Master => chain,
                    _ => track
                        .input_lag
                        .load(Ordering::Acquire)
                        .saturating_add(chain),
                }
            })
            .max()
            .unwrap_or(0)
    }

    fn route_source_lag(&self, route: &CompiledPortRoute) -> u32 {
        let track = &self.tracks[route.source_track];
        let input = track.input_lag.load(Ordering::Acquire);
        match route.source {
            RouteSource::TrackOutput { .. } => {
                input.saturating_add(track.chain_latency.load(Ordering::Acquire))
            }
            RouteSource::Stage { processor, .. } => {
                input.saturating_add(chain_prefix_latency(track, processor + 1))
            }
        }
    }

    /// Returns dynamic plugin parameters keyed by instance.
    pub fn plugin_parameters(&self) -> PluginParameterMap {
        let mut map = std::collections::HashMap::new();
        for track in &self.tracks {
            for processor in &track.processors {
                if let CompiledProcessorKind::SandboxGain(chain) = &processor.processor {
                    map.insert(processor.instance_id, chain.plugin_parameters().to_vec());
                }
            }
        }
        map
    }

    /// Returns a non-RT control handle for an existing sandbox instance.
    pub(crate) fn native_plugin_editor(
        &self,
        instance: InstanceId,
    ) -> Option<crate::NativePluginEditor> {
        self.tracks
            .iter()
            .flat_map(|track| &track.processors)
            .find_map(|processor| {
                if processor.instance_id != instance {
                    return None;
                }
                match &processor.processor {
                    CompiledProcessorKind::SandboxGain(chain) => Some(crate::NativePluginEditor {
                        chain: Arc::clone(chain),
                    }),
                    _ => None,
                }
            })
    }

    pub(crate) fn live_external_instances(&self) -> Vec<InstanceId> {
        self.tracks
            .iter()
            .flat_map(|track| &track.processors)
            .filter(|processor| !matches!(processor.processor, CompiledProcessorKind::BuiltIn(_)))
            .map(|processor| processor.instance_id)
            .collect()
    }

    /// Captures every live external processor's opaque state outside the RT path.
    pub(crate) fn capture_external_plugin_states(&self) -> ExternalPluginStateCapture {
        self.capture_external_plugin_states_matching(None)
    }

    pub(crate) fn capture_external_plugin_states_matching(
        &self,
        instances: Option<&[InstanceId]>,
    ) -> ExternalPluginStateCapture {
        let mut states = Vec::new();
        let mut failed_instances = Vec::new();
        let mut sandbox_boundaries = Vec::new();
        for track in &self.tracks {
            for processor in &track.processors {
                if instances.is_some_and(|instances| !instances.contains(&processor.instance_id)) {
                    continue;
                }
                let state = match &processor.processor {
                    CompiledProcessorKind::BuiltIn(_) => continue,
                    CompiledProcessorKind::SandboxGain(chain) => {
                        if !matches!(
                            chain.health(),
                            float_plugin_sandbox::PluginHealth::Available
                                | float_plugin_sandbox::PluginHealth::BypassedUnhealthy
                        ) {
                            failed_instances.push(processor.instance_id);
                            continue;
                        }
                        let Some(token) = chain.editor_capture_token() else {
                            failed_instances.push(processor.instance_id);
                            continue;
                        };
                        match chain.save_state() {
                            Ok(state) if chain.editor_capture_token_is_current(token) => {
                                sandbox_boundaries.push(CapturedSandboxBoundary {
                                    instance: processor.instance_id,
                                    chain: Arc::clone(chain),
                                    token,
                                });
                                state
                            }
                            Ok(_) | Err(_) => {
                                failed_instances.push(processor.instance_id);
                                continue;
                            }
                        }
                    }
                    CompiledProcessorKind::Hosted { chain_index, .. } => {
                        let Some(chain) = track.hosted_chain.as_ref() else {
                            failed_instances.push(processor.instance_id);
                            continue;
                        };
                        match chain.save_state(*chain_index) {
                            Ok(state) => state,
                            Err(_) => {
                                failed_instances.push(processor.instance_id);
                                continue;
                            }
                        }
                    }
                };
                states.push((processor.instance_id, state));
            }
        }
        ExternalPluginStateCapture {
            states,
            failed_instances,
            sandbox_boundaries,
        }
    }

    /// Retains only sandbox handles; in-process CLAP never crosses to a capture worker.
    pub(crate) fn sandbox_capture_targets(
        &self,
        project: &Project,
    ) -> Vec<crate::plugin_capture::SandboxCaptureTarget> {
        self.tracks
            .iter()
            .flat_map(|track| &track.processors)
            .filter_map(|processor| {
                let CompiledProcessorKind::SandboxGain(chain) = &processor.processor else {
                    return None;
                };
                let effect = project
                    .tracks()
                    .iter()
                    .flat_map(|track| track.chain())
                    .find(|effect| effect.id() == processor.instance_id)?;
                Some(crate::plugin_capture::SandboxCaptureTarget {
                    effect: effect.clone(),
                    editor_token: chain.editor_capture_token(),
                    chain: Arc::clone(chain),
                })
            })
            .collect()
    }

    pub(crate) fn matches_sandbox_capture_target(
        &self,
        target: &crate::plugin_capture::SandboxCaptureTarget,
    ) -> bool {
        self.tracks
            .iter()
            .flat_map(|track| &track.processors)
            .any(|processor| {
                processor.instance_id == target.effect.id()
                    && matches!(&processor.processor,
                CompiledProcessorKind::SandboxGain(chain) if Arc::ptr_eq(chain, &target.chain))
            })
    }

    /// Captures retained CLAP on its owning Service thread, preserving affinity.
    pub(crate) fn capture_hosted_plugin_states(&self) -> ExternalPluginStateCapture {
        let mut captured = ExternalPluginStateCapture {
            states: Vec::new(),
            failed_instances: Vec::new(),
            sandbox_boundaries: Vec::new(),
        };
        for track in &self.tracks {
            for processor in &track.processors {
                let CompiledProcessorKind::Hosted { chain_index, .. } = &processor.processor else {
                    continue;
                };
                let state = track
                    .hosted_chain
                    .as_ref()
                    .and_then(|chain| chain.save_state(*chain_index).ok());
                if let Some(state) = state {
                    captured.states.push((processor.instance_id, state));
                } else {
                    captured.failed_instances.push(processor.instance_id);
                }
            }
        }
        captured
    }

    pub(crate) fn drop_audit(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.drop_audit)
    }

    pub(crate) fn start_processing(&self) {
        for track in &self.tracks {
            if let Some(chain) = &track.hosted_chain {
                let _ = chain.start_processing();
            }
        }
    }

    pub(crate) fn stop_processing(&self) {
        for track in &self.tracks {
            if let Some(chain) = &track.hosted_chain {
                chain.stop_processing();
            }
        }
    }

    /// Clears stateful processor history before a deterministic offline pass.
    ///
    /// Offline graphs are retained to avoid repeatedly launching native plug-in
    /// children. Reset is sent on the control side, never from the RT callback.
    pub(crate) fn reset_for_offline_render(
        &self,
        master_sum_target: Option<usize>,
    ) -> Result<(), GraphCompileError> {
        for (index, track) in self.tracks.iter().enumerate() {
            if !self.track_reaches_master_target(index, master_sum_target, self.tracks.len()) {
                continue;
            }
            for processor in &track.processors {
                processor.reset_for_offline_render()?;
            }
        }
        Ok(())
    }

    pub(crate) fn render_block(
        &self,
        timeline_start: u64,
        output: &mut [f32],
        events: &mut crate::event::RtEventReceiver,
        transport: TransportRenderContext,
    ) {
        let _ = self.render_block_impl(timeline_start, output, Some(events), transport, None);
        self.master_meter.capture(output);
    }

    pub(crate) fn set_note_chase_enabled(&self, enabled: bool) {
        self.note_chase_enabled.store(enabled, Ordering::Relaxed);
    }

    /// Silences the timeline's own contribution without stopping the graph.
    pub(crate) fn set_timeline_idle(&self, idle: bool) {
        let was_idle = self.timeline_idle.swap(idle, Ordering::Relaxed);
        if idle && !was_idle {
            self.request_timeline_stop_release();
        }
    }

    pub(crate) fn request_timeline_stop_release(&self) {
        self.timeline_release_pending.store(true, Ordering::Release);
        for track in &self.tracks {
            track.resume_after_stop.store(true, Ordering::Release);
            track.last_midi_sample.store(i64::MIN, Ordering::Release);
        }
    }

    pub(crate) fn declick_ramp_samples(&self) -> u32 {
        mix_ramp_samples(self.sample_rate)
    }

    pub(crate) fn effect_declick_ramp_samples(&self) -> u32 {
        self.sample_rate.saturating_mul(EFFECT_RAMP_MILLISECONDS) / 1_000
    }

    /// Renders through the same compiled graph code without an RT event source.
    pub fn render_offline_block(&self, timeline_start: u64, output: &mut [f32]) {
        self.render_block_impl(
            timeline_start,
            output,
            None,
            TransportRenderContext {
                playing: true,
                recording: false,
                loop_enabled: self.loop_region.enabled(),
                loop_start: self.loop_region.start(),
                loop_end: self.loop_region.end(),
                timeline_epoch: 0,
            },
            None,
        );
        self.master_meter.capture(output);
    }

    /// Renders one offline block and fails if a sandboxed processor cannot produce it.
    pub fn render_offline_block_checked(
        &self,
        timeline_start: u64,
        output: &mut [f32],
    ) -> Result<(), InstanceId> {
        self.render_offline_block_checked_with_target(timeline_start, output, None)
    }

    /// Renders offline with an optional selected track as the master input.
    ///
    /// This non-RT override supports bus stems while preserving normal upstream routing.
    pub(crate) fn render_offline_block_checked_with_target(
        &self,
        timeline_start: u64,
        output: &mut [f32],
        master_sum_target: Option<usize>,
    ) -> Result<(), InstanceId> {
        let failure = self.render_block_impl(
            timeline_start,
            output,
            None,
            TransportRenderContext {
                playing: true,
                recording: false,
                loop_enabled: self.loop_region.enabled(),
                loop_start: self.loop_region.start(),
                loop_end: self.loop_region.end(),
                timeline_epoch: 0,
            },
            master_sum_target,
        );
        self.master_meter.capture(output);
        failure.map_or(Ok(()), Err)
    }

    /// Resolves a compiled track output slot on the non-RT side.
    pub(crate) fn output_index_for_track(&self, track_id: TrackId) -> Option<usize> {
        self.tracks.iter().position(|track| track.id == track_id)
    }

    pub(crate) fn parallel_track_count(&self) -> usize {
        self.tracks.len()
    }

    /// Atomically drains post-fader peak amplitudes accumulated since the last query.
    pub fn take_track_meters(&self) -> Vec<(TrackId, f32, f32)> {
        self.tracks
            .iter()
            .map(|track| {
                (
                    track.id,
                    f32::from_bits(track.peak_left_bits.swap(0, Ordering::AcqRel)),
                    f32::from_bits(track.peak_right_bits.swap(0, Ordering::AcqRel)),
                )
            })
            .collect()
    }

    /// Returns current master LUFS and true-peak values from Service-side analysis.
    pub fn master_meter(&self) -> MasterMeterSnapshot {
        self.master_meter.snapshot()
    }

    /// Returns a Hann-windowed fixed-bin spectrum of the most recent master samples.
    pub fn master_spectrum(&self) -> MasterSpectrumSnapshot {
        self.master_meter.spectrum()
    }

    /// Drains peak gain reduction accumulated by built-in dynamics instances.
    pub fn take_gain_reduction_meters(&self) -> Vec<GainReductionSnapshot> {
        let mut meters = Vec::new();
        for track in &self.tracks {
            for processor in &track.processors {
                let Some(gain) =
                    processor.take_gain_reduction(crate::metering::GainReductionReader::Mixer)
                else {
                    continue;
                };
                meters.push(GainReductionSnapshot {
                    instance_id: processor.instance_id,
                    gain_reduction_db: crate::metering::gain_to_reduction_db(gain),
                });
            }
        }
        meters
    }

    /// Reads one built-in instance's editor meters without disturbing mixer readers.
    ///
    /// Returns `None` when the instance is absent from this graph or is not a
    /// built-in processor with a meter tap.
    pub fn instance_meters(&self, instance: InstanceId) -> Option<InstanceMeterSnapshot> {
        let processor = self
            .tracks
            .iter()
            .flat_map(|track| track.processors.iter())
            .find(|processor| processor.instance_id == instance)?;
        let meter = processor.meter.as_ref()?;
        let gain_reduction_db = processor
            .take_gain_reduction(crate::metering::GainReductionReader::Editor)
            .map(crate::metering::gain_to_reduction_db);
        Some(meter.snapshot(instance, gain_reduction_db))
    }

    /// Checks the compiled target before control-side audition is queued.
    pub(crate) fn can_trigger_instrument_note(&self, instance: InstanceId) -> bool {
        self.tracks
            .iter()
            .flat_map(|track| &track.processors)
            .any(|processor| {
                processor.instance_id == instance
                    && !processor.bypassed.load(Ordering::Acquire)
                    && match &processor.processor {
                        CompiledProcessorKind::BuiltIn(instrument) => instrument.is_instrument(),
                        CompiledProcessorKind::SandboxGain(chain) => chain.is_instrument(),
                        CompiledProcessorKind::Hosted { .. } => false,
                    }
            })
    }

    pub(crate) fn request_instance_live_midi_reset(&self, instance: InstanceId) -> bool {
        self.tracks
            .iter()
            .find(|track| {
                track
                    .processors
                    .iter()
                    .any(|processor| processor.instance_id == instance)
            })
            .is_some_and(|track| {
                track.request_live_reset();
                true
            })
    }

    /// Plays one note on an instrument for audition, off the timeline.
    ///
    /// A velocity of zero releases the note, following the MIDI convention, so
    /// one entry point serves both a drum pad's one-shot and a held key.
    /// Called only by RT event dispatch; control-side requests never acquire voice
    /// ownership while the callback is rendering. Queue rejection reports failure.
    fn dispatch_instrument_note(&self, instance: InstanceId, note: u8, velocity: u8) -> bool {
        for track in &self.tracks {
            let Some(processor) = track
                .processors
                .iter()
                .find(|candidate| candidate.instance_id == instance)
            else {
                continue;
            };
            if track.live_midi_reset.load(Ordering::Acquire) != 0
                || processor.bypassed.load(Ordering::Acquire)
            {
                return false;
            }
            return match &processor.processor {
                CompiledProcessorKind::BuiltIn(instrument) if instrument.is_instrument() => {
                    if velocity == 0 {
                        instrument.note_off_scoped(note, 0, true);
                    } else {
                        instrument.note_on_scoped(note, velocity, 0, true);
                    }
                    true
                }
                CompiledProcessorKind::SandboxGain(chain) if chain.is_instrument() => chain
                    .push_note_event(float_plugin_sandbox::SandboxNoteEvent {
                        channel: 0,
                        sample_offset: 0,
                        key: note,
                        velocity,
                        note_on: velocity != 0,
                    }),
                CompiledProcessorKind::Hosted { .. } => false,
                _ => false,
            };
        }
        false
    }

    /// Requests a fail-closed MIDI reset without depending on the bounded event queue.
    /// The callback drains stale live events and releases voices using its existing buffers.
    pub fn request_live_midi_reset(&self, track_id: TrackId) -> bool {
        let Some(track) = self.tracks.iter().find(|track| track.id == track_id) else {
            return false;
        };
        track.request_live_reset();
        true
    }

    /// Writes an uncommitted built-in parameter value for audition during an editor gesture.
    ///
    /// Refuses (returns false) when the instance is not a built-in processor in this
    /// graph, the value is rejected by the processor, the parameter changes latency
    /// (which would need PDC re-resolution per gesture step), or an automation lane
    /// drives the parameter. A previewed processor is never adopted by the next
    /// compile, so an abandoned preview cannot outlive a graph rebuild.
    pub fn preview_effect_parameter(
        &self,
        instance: InstanceId,
        parameter: &str,
        value: f64,
    ) -> bool {
        for track in &self.tracks {
            let Some(index) = track
                .processors
                .iter()
                .position(|candidate| candidate.instance_id == instance)
            else {
                continue;
            };
            let processor = &track.processors[index];
            if !matches!(processor.processor, CompiledProcessorKind::BuiltIn(_))
                || processor.parameter_affects_latency(parameter)
                || track
                    .automation
                    .iter()
                    .any(|lane| lane.processor == index && lane.parameter == parameter)
            {
                return false;
            }
            processor.previewed.store(true, Ordering::Release);
            if !processor.set_parameter_rt(None, parameter, value, 0) {
                return false;
            }
            if processor.parameter_requires_output_transition(parameter) {
                self.parameter_revision.fetch_add(1, Ordering::AcqRel);
            }
            return true;
        }
        false
    }

    pub(crate) fn capture_master_output(&self, output: &[f32]) {
        self.master_meter.capture(output);
    }

    pub(crate) fn can_render_static_tracks_parallel(&self) -> bool {
        self.master.is_none()
            && self.sends.is_empty()
            && self.port_routes.is_empty()
            && self.tracks.iter().all(|track| {
                track.hosted_chain.is_none()
                    && track.staged.is_none()
                    && track.kind == TrackKind::Audio
            })
    }

    pub(crate) fn render_static_track_to_atomic(
        &self,
        track_index: usize,
        timeline_start: u64,
        frames: usize,
        scratch: &[std::sync::atomic::AtomicU32],
    ) {
        let Some(track) = self.tracks.get(track_index) else {
            return;
        };
        for frame_offset in 0..frames {
            let sample = frame_offset * 2;
            let mut left = 0.0;
            let mut right = 0.0;
            if let Some(timeline_sample) = timeline_start
                .checked_add(frame_offset as u64)
                .and_then(|sample| i64::try_from(sample).ok())
            {
                track.render_sample_pre_fader(
                    timeline_sample,
                    self.tempo_at_sample(timeline_sample),
                    self.note_chase_enabled.load(Ordering::Relaxed),
                    SourceRenderMode {
                        idle: self.timeline_idle.load(Ordering::Relaxed),
                        offline: false,
                    },
                    &mut left,
                    &mut right,
                );
                track.apply_mix(timeline_sample, &mut left, &mut right);
            }
            // The worker publishes the whole track buffer through its done sequence after this
            // loop, so individual samples need atomicity but no per-sample ordering barrier.
            scratch[sample].store(left.to_bits(), Ordering::Relaxed);
            scratch[sample + 1].store(right.to_bits(), Ordering::Relaxed);
        }
    }

    fn render_block_impl(
        &self,
        timeline_start: u64,
        output: &mut [f32],
        mut events: Option<&mut crate::event::RtEventReceiver>,
        transport: TransportRenderContext,
        master_sum_target: Option<usize>,
    ) -> Option<InstanceId> {
        let frames = output.len() / 2;
        if frames <= self.block_frames || self.tracks.iter().all(|track| track.staged.is_none()) {
            return self.render_chunk(
                timeline_start,
                output,
                events,
                0,
                transport,
                master_sum_target,
            );
        }
        // A sandbox call carries at most `block_frames`. Longer renders are split
        // so staged plug-ins keep a constant latency; graphs without sandboxes
        // keep rendering the whole block at once.
        let mut offset = 0;
        let mut first_failure = None;
        while offset < frames {
            let chunk = (frames - offset).min(self.block_frames);
            let failure = self.render_chunk(
                timeline_start.saturating_add(offset as u64),
                &mut output[offset * 2..(offset + chunk) * 2],
                events.as_deref_mut(),
                offset,
                transport,
                master_sum_target,
            );
            first_failure = first_failure.or(failure);
            offset += chunk;
        }
        first_failure
    }

    // Share output reachability between offline preparation and checked failures.
    // Follow compiled routes without allocation; the track count bounds cycles.
    fn track_reaches_master_target(
        &self,
        source: usize,
        target: Option<usize>,
        remaining: usize,
    ) -> bool {
        if remaining == 0
            || self
                .master
                .is_some_and(|master| self.tracks[master].mute.load(Ordering::Acquire))
        {
            return false;
        }
        let track = &self.tracks[source];
        let direct =
            !track.mute.load(Ordering::Acquire) && track.audible_by_solo.load(Ordering::Acquire);
        if Some(source) == self.master || (direct && target.is_none_or(|target| source == target)) {
            return true;
        }
        self.sends.iter().any(|send| {
            send.source == source
                && send.enabled
                && (direct || send.pre_fader)
                && self.track_reaches_master_target(send.destination, target, remaining - 1)
        }) || self.port_routes.iter().any(|route| {
            route.source_track == source
                && route.enabled
                && (direct
                    || matches!(route.source, RouteSource::Stage { .. })
                    || matches!(route.source, RouteSource::TrackOutput { pre_fader: true }))
                && self.track_reaches_master_target(route.destination_track, target, remaining - 1)
        })
    }

    fn relevant_render_failure(
        &self,
        failure: Option<InstanceId>,
        track_index: usize,
        master_sum_target: Option<usize>,
    ) -> Option<InstanceId> {
        failure.filter(|_| {
            self.track_reaches_master_target(track_index, master_sum_target, self.tracks.len())
        })
    }

    fn render_chunk(
        &self,
        timeline_start: u64,
        output: &mut [f32],
        mut events: Option<&mut crate::event::RtEventReceiver>,
        event_base: usize,
        transport: TransportRenderContext,
        master_sum_target: Option<usize>,
    ) -> Option<InstanceId> {
        self.last_rendered_timeline_sample.store(
            timeline_start
                .saturating_add((output.len() / 2).saturating_sub(1) as u64)
                .min(i64::MAX as u64) as i64,
            Ordering::Release,
        );
        let offline = events.is_none();
        let transport_info = self.transport_info(timeline_start, transport);
        output.fill(0.0);
        let frames = output.len() / 2;
        assert!(
            frames <= MAX_HOSTED_BLOCK_FRAMES,
            "render block exceeds the compiled scratch capacity"
        );
        for track_scratch in &self.track_output_scratch {
            for sample in &track_scratch[..frames] {
                sample.store(0.0, 0.0);
            }
        }
        for track_scratch in &self.track_pre_fader_scratch {
            for sample in &track_scratch[..frames] {
                sample.store(0.0, 0.0);
            }
        }
        for track in &self.tracks {
            if let Some(chain) = &track.hosted_chain {
                let _ = chain.begin_block(frames);
            }
            if track.live_midi_reset.load(Ordering::Acquire) == 1 && track.reset_live_midi(0) {
                let _ = track.live_midi_reset.compare_exchange(
                    1,
                    2,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                );
            }
        }
        if self.timeline_release_pending.load(Ordering::Acquire) {
            let mut pending = false;
            for track in &self.tracks {
                pending |= track.release_timeline_voices(0);
            }
            self.timeline_release_pending
                .store(pending, Ordering::Release);
        }
        let release_pending = self.timeline_release_pending.load(Ordering::Acquire);
        let mut first_failure = None;
        let idle = self.timeline_idle.load(Ordering::Relaxed) || release_pending;
        for frame_offset in 0..frames {
            if let Some(receiver) = events.as_deref_mut() {
                while receiver
                    .peek()
                    .is_some_and(|event| event.sample_offset as usize <= event_base + frame_offset)
                {
                    if let Some(event) = receiver.pop() {
                        self.apply_event(BlockEvent {
                            sample_offset: event.sample_offset.saturating_sub(event_base as u32),
                            ..event
                        });
                    }
                }
            }
            let Some(timeline_sample) = timeline_start.checked_add(frame_offset as u64) else {
                break;
            };
            let Ok(timeline_sample) = i64::try_from(timeline_sample) else {
                break;
            };
            let tempo = self.tempo_at_sample(timeline_sample);
            for (track_index, track) in self.tracks.iter().enumerate() {
                if matches!(track.kind, TrackKind::Audio | TrackKind::Midi) {
                    if track.hosted_chain.is_some() {
                        track.render_hosted_input_sample(
                            timeline_sample,
                            frame_offset,
                            self.note_chase_enabled.load(Ordering::Relaxed),
                            idle,
                            offline,
                        );
                    } else if let Some(staged) = &track.staged {
                        track.render_staged_source_sample(
                            staged,
                            timeline_sample,
                            frame_offset,
                            tempo,
                            self.note_chase_enabled.load(Ordering::Relaxed),
                            SourceRenderMode { idle, offline },
                        );
                    } else {
                        let mut left = 0.0;
                        let mut right = 0.0;
                        track.render_sample_pre_fader(
                            timeline_sample,
                            tempo,
                            self.note_chase_enabled.load(Ordering::Relaxed),
                            SourceRenderMode { idle, offline },
                            &mut left,
                            &mut right,
                        );
                        self.publish_track_frame(
                            track_index,
                            frame_offset,
                            timeline_sample,
                            left,
                            right,
                        );
                    }
                }
            }
        }
        for (track_index, track) in self.tracks.iter().enumerate() {
            if matches!(track.kind, TrackKind::Audio | TrackKind::Midi)
                && track.hosted_chain.is_some()
            {
                self.finish_hosted_track_to_scratch(track_index, timeline_start, frames);
            }
        }

        // Every source is rendered once. Tracks complete in routing order so a bus
        // or a plug-in output can feed later tracks without re-running any
        // stateful processor.
        for &track_index in &self.track_order {
            let track = &self.tracks[track_index];
            match track.kind {
                TrackKind::Audio | TrackKind::Midi => {
                    if track.staged.is_some() {
                        let failure = self.run_stages(
                            track_index,
                            timeline_start,
                            frames,
                            offline,
                            &transport_info,
                        );
                        first_failure = first_failure.or(self.relevant_render_failure(
                            failure,
                            track_index,
                            master_sum_target,
                        ));
                        self.finish_staged_track(track_index, timeline_start, frames, None);
                    }
                }
                TrackKind::Bus => {
                    let failure = self.render_bus(
                        track_index,
                        timeline_start,
                        frames,
                        offline,
                        &transport_info,
                    );
                    first_failure = first_failure.or(self.relevant_render_failure(
                        failure,
                        track_index,
                        master_sum_target,
                    ));
                }
                TrackKind::Master => {}
            }
        }

        for frame in 0..frames {
            let mut left = 0.0;
            let mut right = 0.0;
            if let Some(track_index) = master_sum_target {
                if let Some(samples) = self.track_output_scratch.get(track_index) {
                    (left, right) = samples[frame].load();
                }
            } else {
                for (track_index, track) in self.tracks.iter().enumerate() {
                    if matches!(
                        track.kind,
                        TrackKind::Audio | TrackKind::Midi | TrackKind::Bus
                    ) {
                        let (track_left, track_right) =
                            self.track_output_scratch[track_index][frame].load();
                        left += track_left;
                        right += track_right;
                    }
                }
            }
            if let Some(master_index) = self.master {
                let master = &self.tracks[master_index];
                let timeline_sample = timeline_start.saturating_add(frame as u64) as i64;
                if master.hosted_chain.is_some() {
                    master.set_hosted_input_sample(timeline_sample, frame, left, right);
                } else if let Some(staged) = &master.staged {
                    master.apply_staged_foreign_automation(staged, timeline_sample, frame);
                    crate::bus_stage::store(&staged.plane_left, frame, left);
                    crate::bus_stage::store(&staged.plane_right, frame, right);
                } else {
                    master.process_input_sample_pre_fader(
                        timeline_sample,
                        self.tempo_at_sample(timeline_sample),
                        &mut left,
                        &mut right,
                    );
                    master.apply_mix(timeline_sample, &mut left, &mut right);
                    output[frame * 2] = left;
                    output[frame * 2 + 1] = right;
                }
            } else {
                output[frame * 2] = left;
                output[frame * 2 + 1] = right;
            }
        }
        if let Some(master_index) = self.master {
            let master = &self.tracks[master_index];
            if master.hosted_chain.is_some() {
                self.finish_hosted_track_to_output(master_index, timeline_start, frames, output);
            } else if master.staged.is_some() {
                let failure = self.run_stages(
                    master_index,
                    timeline_start,
                    frames,
                    offline,
                    &transport_info,
                );
                first_failure = first_failure.or(self.relevant_render_failure(
                    failure,
                    master_index,
                    master_sum_target,
                ));
                self.finish_staged_track(master_index, timeline_start, frames, Some(output));
            }
        }
        if transport.playing && !release_pending {
            for track in &self.tracks {
                track.resume_after_stop.store(false, Ordering::Release);
            }
        }
        for track in &self.tracks {
            let _ =
                track
                    .live_midi_reset
                    .compare_exchange(2, 0, Ordering::AcqRel, Ordering::Acquire);
        }
        first_failure
    }

    /// Mixes a bus track's sends and plug-in routes, then runs its chain.
    fn render_bus(
        &self,
        track_index: usize,
        timeline_start: u64,
        frames: usize,
        offline: bool,
        transport: &SandboxTransportInfo,
    ) -> Option<InstanceId> {
        let track = &self.tracks[track_index];
        for frame in 0..frames {
            let mut left = 0.0;
            let mut right = 0.0;
            for send in &self.sends {
                if send.enabled && send.destination == track_index {
                    let source = if send.pre_fader {
                        &self.track_pre_fader_scratch[send.source]
                    } else {
                        &self.track_output_scratch[send.source]
                    };
                    let (source_left, source_right) = source[frame].load();
                    left += source_left * send.gain;
                    right += source_right * send.gain;
                }
            }
            for route in &self.port_routes {
                if route.destination_track == track_index
                    && matches!(route.destination, RouteDestination::TrackInput)
                {
                    let (route_left, route_right) = self.route_sample(route, frame);
                    left += route_left;
                    right += route_right;
                }
            }
            let timeline_sample = timeline_start.saturating_add(frame as u64) as i64;
            if track.hosted_chain.is_some() {
                track.set_hosted_input_sample(timeline_sample, frame, left, right);
            } else if let Some(staged) = &track.staged {
                crate::bus_stage::store(&staged.plane_left, frame, left);
                crate::bus_stage::store(&staged.plane_right, frame, right);
            } else {
                track.process_input_sample_pre_fader(
                    timeline_sample,
                    self.tempo_at_sample(timeline_sample),
                    &mut left,
                    &mut right,
                );
                self.publish_track_frame(track_index, frame, timeline_sample, left, right);
            }
        }
        if track.hosted_chain.is_some() {
            self.finish_hosted_track_to_scratch(track_index, timeline_start, frames);
        } else if track.staged.is_some() {
            if let Some(staged) = &track.staged {
                // Automation for the sandboxes on a bus is queued per frame, as the
                // per-sample source render does for audio and MIDI tracks.
                for frame in 0..frames {
                    let timeline_sample = timeline_start.saturating_add(frame as u64) as i64;
                    track.apply_staged_foreign_automation(staged, timeline_sample, frame);
                }
            }
            let failure = self.run_stages(track_index, timeline_start, frames, offline, transport);
            self.finish_staged_track(track_index, timeline_start, frames, None);
            return failure;
        }
        None
    }

    /// Stores one pre-fader frame and its mixed result for sends and the master.
    ///
    /// A track that feeds a plug-in bus route keeps its source lag as small as
    /// the routes require, so its taps stay early enough to align with their
    /// destinations. Its published frames are then delayed to the common output
    /// lag, and the fader is evaluated at the time the frame is heard.
    fn publish_track_frame(
        &self,
        track_index: usize,
        frame: usize,
        timeline_sample: i64,
        mut left: f32,
        mut right: f32,
    ) {
        let track = &self.tracks[track_index];
        let Some(tap) = &track.route_tap else {
            self.track_pre_fader_scratch[track_index][frame].store(left, right);
            track.apply_mix(timeline_sample, &mut left, &mut right);
            self.track_output_scratch[track_index][frame].store(left, right);
            return;
        };
        tap.pre_fader[frame].store(left, right);
        let (pre_left, pre_right) = tap.pre_delay.process(left, right);
        self.track_pre_fader_scratch[track_index][frame].store(pre_left, pre_right);
        track.apply_mix(
            timeline_sample.saturating_add(i64::from(tap.pre_delay.delay())),
            &mut left,
            &mut right,
        );
        tap.post_fader[frame].store(left, right);
        let (post_left, post_right) = tap.post_delay.process(left, right);
        self.track_output_scratch[track_index][frame].store(post_left, post_right);
    }

    /// Reads one frame of a plug-in bus route after conversion, delay and gain.
    ///
    /// Called exactly once per frame per route, so the route delay advances in
    /// step with the timeline even while the route is disabled.
    fn route_sample(&self, route: &CompiledPortRoute, frame: usize) -> (f32, f32) {
        let (left, right) = match route.source {
            RouteSource::TrackOutput { pre_fader } => {
                match &self.tracks[route.source_track].route_tap {
                    Some(tap) if pre_fader => tap.pre_fader[frame].load(),
                    Some(tap) => tap.post_fader[frame].load(),
                    None => (0.0, 0.0),
                }
            }
            RouteSource::Stage {
                segment, output, ..
            } => match self.tracks[route.source_track]
                .staged
                .as_ref()
                .map(|staged| &staged.segments[segment])
            {
                Some(StageSegment::Foreign(stage)) => {
                    let bus = &stage.aligned[output];
                    let left = crate::bus_stage::load(bus.left(), frame);
                    let right = if bus.channels() == 2 {
                        crate::bus_stage::load(bus.right(), frame)
                    } else {
                        0.0
                    };
                    (left, right)
                }
                _ => (0.0, 0.0),
            },
        };
        let (left, right) = match route.channel_mode {
            PluginBusChannelMode::Native => (left, right),
            PluginBusChannelMode::MonoToStereo => (left, left),
            PluginBusChannelMode::StereoToMono => {
                let mono = (left + right) * 0.5;
                (mono, mono)
            }
        };
        let (left, right) = route.delay.process(left, right);
        if route.enabled {
            (left * route.gain, right * route.gain)
        } else {
            (0.0, 0.0)
        }
    }

    /// Runs a staged track chain on its plane, from the first sandbox onward.
    fn run_stages(
        &self,
        track_index: usize,
        timeline_start: u64,
        frames: usize,
        offline: bool,
        transport: &SandboxTransportInfo,
    ) -> Option<InstanceId> {
        use crate::bus_stage::{load, store};
        let track = &self.tracks[track_index];
        let Some(staged) = &track.staged else {
            return None;
        };
        let mut first_failure = None;
        for (segment_index, segment) in staged.segments.iter().enumerate() {
            match segment {
                StageSegment::BuiltIn { start, end } => {
                    for frame in 0..frames {
                        let timeline_sample = timeline_start.saturating_add(frame as u64) as i64;
                        for lane in track
                            .automation
                            .iter()
                            .filter(|lane| (*start..*end).contains(&lane.processor))
                        {
                            if let Some(value) = lane.rendered_value(timeline_sample.max(0) as u64)
                            {
                                track.processors[lane.processor].set_parameter_rt(
                                    None,
                                    &lane.parameter,
                                    value,
                                    0,
                                );
                            }
                        }
                        let mut left = load(&staged.plane_left, frame);
                        let mut right = load(&staged.plane_right, frame);
                        let tempo = self.tempo_at_sample(timeline_sample);
                        for processor in &track.processors[*start..*end] {
                            if processor.is_bypassed() {
                                continue;
                            }
                            processor.set_tempo(tempo);
                            processor.process_frame(&mut left, &mut right);
                        }
                        store(&staged.plane_left, frame, left);
                        store(&staged.plane_right, frame, right);
                    }
                }
                StageSegment::Foreign(stage) => {
                    for (position, bus) in stage.inputs.iter().enumerate() {
                        for frame in 0..frames {
                            let (mut left, mut right) = if Some(position) == stage.main_input {
                                (
                                    load(&staged.plane_left, frame),
                                    load(&staged.plane_right, frame),
                                )
                            } else {
                                (0.0, 0.0)
                            };
                            for route in &self.port_routes {
                                if route.destination_track == track_index
                                    && matches!(
                                        route.destination,
                                        RouteDestination::Stage { segment, input, .. }
                                            if segment == segment_index && input == position
                                    )
                                {
                                    let (route_left, route_right) = self.route_sample(route, frame);
                                    left += route_left;
                                    right += route_right;
                                }
                            }
                            store(bus.left(), frame, left);
                            if bus.channels() == 2 {
                                store(bus.right(), frame, right);
                            }
                        }
                    }
                    if track.processors[stage.processor].is_bypassed() {
                        // A bypassed instance passes the plane through untouched. Its
                        // buses are silent, so routes tapping them must not replay the
                        // last block the instance produced.
                        for bus in &stage.aligned {
                            for frame in 0..frames {
                                store(bus.left(), frame, 0.0);
                                if bus.channels() == 2 {
                                    store(bus.right(), frame, 0.0);
                                }
                            }
                        }
                        continue;
                    }
                    let (block, offline_failed) = if offline {
                        stage.chain.push_transport_info(*transport);
                        match stage.chain.process_bus_buffers_offline_block_checked(
                            frames,
                            &stage.inputs,
                            &stage.outputs,
                        ) {
                            Ok(
                                float_plugin_sandbox::SandboxOfflineBlockOutcome::Ready(block)
                                | float_plugin_sandbox::SandboxOfflineBlockOutcome::Priming(block),
                            ) => (block, false),
                            Err(_) => {
                                first_failure
                                    .get_or_insert(track.processors[stage.processor].instance_id);
                                for bus in &stage.outputs {
                                    for frame in 0..bus.frames() {
                                        store(bus.left(), frame, 0.0);
                                        if bus.channels() == 2 {
                                            store(bus.right(), frame, 0.0);
                                        }
                                    }
                                }
                                (
                                    float_plugin_sandbox::SandboxBusBlock {
                                        output_frames: frames,
                                        ready: false,
                                    },
                                    true,
                                )
                            }
                        }
                    } else {
                        (
                            stage.chain.process_bus_buffers_rt_block_with_transport(
                                frames,
                                &stage.inputs,
                                &stage.outputs,
                                Some(transport),
                            ),
                            false,
                        )
                    };
                    for (position, fifos) in stage.fifos.iter().enumerate() {
                        let bus = &stage.outputs[position];
                        for frame in 0..block.output_frames.min(bus.frames()) {
                            let (left, right) = if block.ready {
                                let left = load(bus.left(), frame);
                                let right = if bus.channels() == 2 {
                                    load(bus.right(), frame)
                                } else {
                                    left
                                };
                                (left, right)
                            } else if !offline_failed && Some(position) == stage.main_output {
                                (
                                    load(&stage.previous_left, frame),
                                    load(&stage.previous_right, frame),
                                )
                            } else {
                                (0.0, 0.0)
                            };
                            fifos[0].push(left);
                            fifos[1].push(right);
                        }
                    }
                    for frame in 0..frames {
                        let (left, right) = match stage.main_input {
                            Some(main) => {
                                let bus = &stage.inputs[main];
                                let left = load(bus.left(), frame);
                                let right = if bus.channels() == 2 {
                                    load(bus.right(), frame)
                                } else {
                                    left
                                };
                                (left, right)
                            }
                            None => (0.0, 0.0),
                        };
                        store(&stage.previous_left, frame, left);
                        store(&stage.previous_right, frame, right);
                    }
                    for (position, fifos) in stage.fifos.iter().enumerate() {
                        let bus = &stage.aligned[position];
                        for frame in 0..frames {
                            store(bus.left(), frame, fifos[0].pop());
                            let right = fifos[1].pop();
                            if bus.channels() == 2 {
                                store(bus.right(), frame, right);
                            }
                        }
                    }
                    for frame in 0..frames {
                        let (left, right) = match stage.main_output {
                            Some(main) => {
                                let bus = &stage.aligned[main];
                                let left = load(bus.left(), frame);
                                let right = if bus.channels() == 2 {
                                    load(bus.right(), frame)
                                } else {
                                    left
                                };
                                (left, right)
                            }
                            None => (0.0, 0.0),
                        };
                        store(&staged.plane_left, frame, left);
                        store(&staged.plane_right, frame, right);
                    }
                }
            }
        }
        first_failure
    }

    /// Applies the fader stage to a staged plane and publishes the result.
    fn finish_staged_track(
        &self,
        track_index: usize,
        timeline_start: u64,
        frames: usize,
        mut output: Option<&mut [f32]>,
    ) {
        let track = &self.tracks[track_index];
        let Some(staged) = &track.staged else {
            return;
        };
        for frame in 0..frames {
            let mut left = crate::bus_stage::load(&staged.plane_left, frame);
            let mut right = crate::bus_stage::load(&staged.plane_right, frame);
            let timeline_sample = timeline_start.saturating_add(frame as u64) as i64;
            match output.as_deref_mut() {
                Some(output) => {
                    track.apply_mix(timeline_sample, &mut left, &mut right);
                    output[frame * 2] = left;
                    output[frame * 2 + 1] = right;
                }
                None => {
                    self.publish_track_frame(track_index, frame, timeline_sample, left, right);
                }
            }
        }
    }

    fn finish_hosted_track_to_scratch(
        &self,
        track_index: usize,
        timeline_start: u64,
        frames: usize,
    ) {
        let track = &self.tracks[track_index];
        let Some(chain) = &track.hosted_chain else {
            return;
        };
        let _ = chain.process();
        for frame in 0..frames {
            if let Some((left, right)) = chain.output_frame(frame) {
                let timeline_sample = timeline_start.saturating_add(frame as u64) as i64;
                self.publish_track_frame(track_index, frame, timeline_sample, left, right);
            }
        }
    }

    fn finish_hosted_track_to_output(
        &self,
        track_index: usize,
        timeline_start: u64,
        frames: usize,
        output: &mut [f32],
    ) {
        let track = &self.tracks[track_index];
        let Some(chain) = &track.hosted_chain else {
            return;
        };
        let _ = chain.process();
        for frame in 0..frames {
            if let Some((mut left, mut right)) = chain.output_frame(frame) {
                let timeline_sample = timeline_start.saturating_add(frame as u64) as i64;
                track.apply_mix(timeline_sample, &mut left, &mut right);
                output[frame * 2] = left;
                output[frame * 2 + 1] = right;
            }
        }
    }

    fn apply_event(&self, event: BlockEvent) {
        match event.event {
            RtEvent::SetParam {
                track,
                parameter,
                value,
                write,
            } => {
                if let Some(track) = self.tracks.iter().find(|candidate| candidate.id == track) {
                    let kind = match parameter {
                        RtTrackParameter::GainDb => CompiledTrackParamKind::Fader,
                        RtTrackParameter::Pan => CompiledTrackParamKind::Pan,
                    };
                    if let Some(write) = write
                        && let Some(lane) =
                            track.track_automation.iter().find(|lane| lane.kind == kind)
                    {
                        lane.values.apply_write(write, value);
                        return;
                    }
                    if matches!(
                        write,
                        Some(
                            AutomationWrite::TouchEnd
                                | AutomationWrite::Resume
                                | AutomationWrite::LatchEnd
                        )
                    ) {
                        return;
                    }
                    match parameter {
                        RtTrackParameter::GainDb => {
                            track.gain_db_bits.store(value.to_bits(), Ordering::Release);
                        }
                        RtTrackParameter::Pan => {
                            track.pan_bits.store(value.to_bits(), Ordering::Release);
                        }
                    }
                }
            }
            RtEvent::SetPluginParam {
                instance,
                parameter,
                value,
                write,
            } => {
                for track in &self.tracks {
                    let Some(processor) = track
                        .processors
                        .iter()
                        .position(|candidate| candidate.instance_id == instance)
                    else {
                        continue;
                    };
                    let Some(parameter_name) = parameter.builtin_id() else {
                        if write != AutomationWrite::Commit
                            && let Some(lane) = track.automation.iter().find(|lane| {
                                lane.processor == processor
                                    && (lane.matches_rt_parameter(parameter)
                                        || track.processors[processor]
                                            .matches_hosted_automation_parameter(
                                                parameter,
                                                &lane.parameter,
                                            ))
                            })
                        {
                            lane.apply_write(write, value);
                            return;
                        }
                        track.processors[processor].set_parameter_event_rt(
                            track.hosted_chain.as_ref(),
                            parameter,
                            value,
                            event.sample_offset,
                        );
                        return;
                    };
                    let requires_output_transition = track.processors[processor]
                        .parameter_requires_output_transition(parameter_name);
                    let affects_latency =
                        track.processors[processor].parameter_affects_latency(parameter_name);
                    if write != AutomationWrite::Commit
                        && let Some(lane) = track.automation.iter().find(|lane| {
                            lane.processor == processor && lane.parameter == parameter_name
                        })
                    {
                        lane.apply_write(write, value);
                    } else {
                        track.processors[processor].set_parameter_rt(
                            track.hosted_chain.as_ref(),
                            parameter_name,
                            value,
                            event.sample_offset,
                        );
                    }
                    if affects_latency {
                        self.resolve_pdc();
                    }
                    if requires_output_transition {
                        self.parameter_revision.fetch_add(1, Ordering::AcqRel);
                    }
                    return;
                }
            }
            RtEvent::InstrumentNote {
                instance,
                note,
                velocity,
            } => {
                if !self.dispatch_instrument_note(instance, note, velocity) && velocity == 0 {
                    self.request_instance_live_midi_reset(instance);
                }
            }
            RtEvent::NoteOn {
                track,
                key,
                velocity,
            } => {
                self.apply_live_note(
                    track,
                    0,
                    key.min(127),
                    velocity.min(127),
                    event.sample_offset,
                );
            }
            RtEvent::NoteOff { track, key } => {
                self.apply_live_note(track, 0, key.min(127), 0, event.sample_offset);
            }
            RtEvent::MidiChannelMessage {
                track,
                status,
                data1,
                data2,
            } => {
                let channel = status & 0x0f;
                let key = data1.min(127);
                let value = data2.min(127);
                match status & 0xf0 {
                    0x90 => self.apply_live_note(track, channel, key, value, event.sample_offset),
                    0x80 => self.apply_live_note(track, channel, key, 0, event.sample_offset),
                    0xb0 => self.apply_midi_event_on_channel(
                        track,
                        channel,
                        MidiEventKind::ControlChange {
                            controller: key,
                            value,
                        },
                        event.sample_offset,
                    ),
                    0xc0 => self.apply_midi_event_on_channel(
                        track,
                        channel,
                        MidiEventKind::ProgramChange { program: key },
                        event.sample_offset,
                    ),
                    0xd0 => self.apply_midi_event_on_channel(
                        track,
                        channel,
                        MidiEventKind::ChannelPressure { value: key },
                        event.sample_offset,
                    ),
                    0xe0 => self.apply_midi_event_on_channel(
                        track,
                        channel,
                        MidiEventKind::PitchBend {
                            value: u16::from(key) | (u16::from(value) << 7),
                        },
                        event.sample_offset,
                    ),
                    _ => {}
                }
            }
            RtEvent::PitchBend { track, value } => self.apply_midi_event(
                track,
                MidiEventKind::PitchBend {
                    value: value.min(16_383),
                },
                event.sample_offset,
            ),
            RtEvent::ControlChange {
                track,
                controller,
                value,
            } => self.apply_midi_event(
                track,
                MidiEventKind::ControlChange {
                    controller: controller.min(127),
                    value: value.min(127),
                },
                event.sample_offset,
            ),
            RtEvent::ChannelPressure { track, value } => self.apply_midi_event(
                track,
                MidiEventKind::ChannelPressure {
                    value: value.min(127),
                },
                event.sample_offset,
            ),
        }
    }

    fn apply_live_note(
        &self,
        track_id: TrackId,
        channel: u8,
        key: u8,
        velocity: u8,
        sample_offset: u32,
    ) {
        let Some(track) = self.tracks.iter().find(|track| track.id == track_id) else {
            return;
        };
        if track.live_midi_reset.load(Ordering::Acquire) != 0 {
            return;
        }
        let count = &track.live_notes[usize::from(channel) * 128 + usize::from(key)];
        if velocity != 0 {
            count.store(
                count.load(Ordering::Relaxed).saturating_add(1),
                Ordering::Relaxed,
            );
            for &processor in &track.instrument_processors {
                track.processors[processor].note_on_scoped(key, velocity, channel, true);
            }
            for &processor in &track.external_midi_processors {
                let sent = track.processors[processor].note_on_external(
                    track.hosted_chain.as_ref(),
                    key,
                    velocity,
                    channel,
                    sample_offset,
                );
                if !sent {
                    track.request_live_reset();
                }
            }
        } else {
            count.store(
                count.load(Ordering::Relaxed).saturating_sub(1),
                Ordering::Relaxed,
            );
            for &processor in &track.instrument_processors {
                track.processors[processor].note_off_scoped(key, channel, true);
            }
            for &processor in &track.external_midi_processors {
                let sent = track.processors[processor].note_off_external(
                    track.hosted_chain.as_ref(),
                    key,
                    channel,
                    sample_offset,
                );
                if !sent {
                    track.request_live_reset();
                }
            }
        }
    }

    fn apply_midi_event(&self, track_id: TrackId, kind: MidiEventKind, sample_offset: u32) {
        self.apply_midi_event_on_channel(track_id, 0, kind, sample_offset);
    }

    fn apply_midi_event_on_channel(
        &self,
        track_id: TrackId,
        channel: u8,
        kind: MidiEventKind,
        sample_offset: u32,
    ) {
        let Some(track) = self.tracks.iter().find(|track| track.id == track_id) else {
            return;
        };
        if track.live_midi_reset.load(Ordering::Acquire) != 0 {
            return;
        }
        for &processor in &track.instrument_processors {
            track.processors[processor].midi_event_scoped(kind, channel, true);
        }
        for &processor in &track.external_midi_processors {
            let sent = track.processors[processor].midi_event_external(
                track.hosted_chain.as_ref(),
                kind,
                channel,
                sample_offset,
            );
            if !sent {
                track.request_live_reset();
            }
        }
    }

    fn tempo_at_sample(&self, timeline_sample: i64) -> f64 {
        let segments = self.tempo_map.segments();
        let index = segments
            .partition_point(|segment| segment.start_sample().get() <= timeline_sample)
            .saturating_sub(1);
        segments[index].bpm()
    }

    fn transport_info(
        &self,
        timeline_start: u64,
        transport: TransportRenderContext,
    ) -> SandboxTransportInfo {
        let TransportRenderContext {
            playing,
            recording,
            loop_enabled,
            loop_start,
            loop_end,
            timeline_epoch,
        } = transport;
        let sample = i64::try_from(timeline_start).unwrap_or(i64::MAX).max(0);
        let beat = self
            .tempo_map
            .sample_to_beat(SampleTime::new(sample).unwrap_or(SampleTime::ZERO));
        let (signature, bar_start_ticks) = meter_position(&self.meter_map, beat);
        let mut flags = TRANSPORT_FLAG_VALID;
        if playing {
            flags |= TRANSPORT_FLAG_PLAYING;
        }
        if recording {
            flags |= TRANSPORT_FLAG_RECORDING;
        }
        if loop_enabled && loop_start < loop_end {
            flags |= TRANSPORT_FLAG_CYCLING;
        }
        let loop_beat = |sample: u64| {
            let sample = SampleTime::new(i64::try_from(sample).unwrap_or(i64::MAX))
                .unwrap_or(SampleTime::ZERO);
            self.tempo_map.sample_to_beat(sample).get() as f64 / TICKS_PER_QUARTER as f64
        };
        SandboxTransportInfo {
            sample_rate: f64::from(self.sample_rate),
            tempo: self.tempo_at_sample(sample),
            project_time_samples: sample,
            project_time_music: beat.get() as f64 / TICKS_PER_QUARTER as f64,
            bar_position_music: bar_start_ticks as f64 / TICKS_PER_QUARTER as f64,
            time_sig_numerator: i32::from(signature.numerator()),
            time_sig_denominator: i32::from(signature.denominator()),
            flags,
            _reserved: [0; 3],
            cycle_start_music: loop_beat(loop_start),
            cycle_end_music: loop_beat(loop_end),
            timeline_epoch,
        }
    }
}

fn meter_position(meter_map: &MeterMap, beat: BeatTick) -> (TimeSignature, i64) {
    let segments = meter_map.segments();
    let index = segments
        .partition_point(|segment| segment.start_beat() <= beat)
        .saturating_sub(1);
    let segment = &segments[index];
    let signature = segment.time_signature();
    let bar_ticks = TICKS_PER_QUARTER
        .saturating_mul(4)
        .checked_div(i64::from(signature.denominator()))
        .unwrap_or(0)
        .saturating_mul(i64::from(signature.numerator()));
    let anchor = segment.start_beat().get();
    let bar_start = if bar_ticks > 0 {
        anchor.saturating_add(
            beat.get()
                .saturating_sub(anchor)
                .div_euclid(bar_ticks)
                .saturating_mul(bar_ticks),
        )
    } else {
        anchor
    };
    (signature, bar_start)
}

fn mix_ramp_samples(sample_rate: u32) -> u32 {
    (sample_rate / 1_000 * MIX_RAMP_MILLISECONDS).max(1)
}

impl Drop for CompiledGraph {
    fn drop(&mut self) {
        let mut chains: HashMap<usize, (Arc<SandboxGainChain>, usize)> = HashMap::new();
        for track in &self.tracks {
            for processor in &track.processors {
                if let CompiledProcessorKind::SandboxGain(chain) = &processor.processor {
                    let key = Arc::as_ptr(chain) as usize;
                    let entry = chains.entry(key).or_insert_with(|| (Arc::clone(chain), 0));
                    entry.1 += 1;
                }
            }
            if let Some(staged) = &track.staged {
                for segment in &staged.segments {
                    if let StageSegment::Foreign(stage) = segment {
                        let key = Arc::as_ptr(&stage.chain) as usize;
                        let entry = chains
                            .entry(key)
                            .or_insert_with(|| (Arc::clone(&stage.chain), 0));
                        entry.1 += 1;
                    }
                }
            }
        }
        for (chain, internal_refs) in chains.into_values() {
            if Arc::strong_count(&chain) == internal_refs + 1 {
                // +1 is this temporary Drop-local Arc. Other graph generations
                // or the live RT graph keep the tenant alive until their own Drop.
                chain.shutdown_child();
            }
        }
        assert!(
            !self.drop_audit.swap(true, Ordering::AcqRel),
            "compiled graph dropped more than once"
        );
    }
}

struct CompiledTrack {
    /// Block-staged chain for tracks hosting sandboxed plug-ins.
    staged: Option<StagedChain>,
    /// Timeline lag of the signal entering this track's chain, for route PDC.
    input_lag: AtomicU32,
    /// Early taps and output alignment for a track that feeds plug-in bus routes.
    route_tap: Option<RouteTap>,
    id: TrackId,
    kind: TrackKind,
    clips: Vec<CompiledClip>,
    midi_notes: Vec<CompiledMidiNote>,
    midi_note_off_indices: Vec<usize>,
    midi_events: Vec<CompiledMidiEvent>,
    sample_rate: u32,
    processors: Vec<CompiledProcessor>,
    instrument_processors: Vec<usize>,
    /// Counts live key presses by channel; updated by the single RT event consumer.
    live_notes: Box<[AtomicU16]>,
    /// 0 normal, 1 reset requested, 2 reset complete until this chunk drains old events.
    live_midi_reset: AtomicU8,
    live_builtin_reset_done: AtomicBool,
    pending_builtin_midi_reset: AtomicBool,
    live_reset_controls: Box<[AtomicU8]>,
    external_midi_processors: Vec<usize>,
    /// Per-processor timeline note/sustain ledger. Retained foreign processors
    /// share this bounded atomic state across graph generations so a later Stop
    /// can release notes accepted before a structural graph replacement.
    timeline_midi_ledgers: Vec<Option<Arc<TimelineMidiLedger>>>,
    /// Lets resume chase timeline notes without resetting stopped audition voices.
    resume_after_stop: AtomicBool,
    /// Keeps timeline MIDI gated while a discontinuity's bounded release queue
    /// is full. Cleared once all retained processor ledgers have been released.
    pending_external_midi_reset: AtomicBool,
    has_external_instrument: bool,
    automation: Vec<CompiledAutomation>,
    track_automation: Vec<CompiledTrackParam>,
    hosted_chain: Option<RetainedClapChain>,
    chain_latency: std::sync::atomic::AtomicU32,
    compensated_delay: std::sync::atomic::AtomicU32,
    gain_db_bits: AtomicU64,
    pan_bits: AtomicU64,
    current_gain_db_bits: AtomicU64,
    current_pan_bits: AtomicU64,
    mix_ramp_remaining: AtomicU32,
    peak_left_bits: std::sync::atomic::AtomicU32,
    peak_right_bits: std::sync::atomic::AtomicU32,
    mute: AtomicBool,
    audible_by_solo: AtomicBool,
    last_midi_sample: AtomicI64,
}

impl CompiledTrack {
    fn record_timeline_note(&self, processor: usize, channel: u8, key: u8, note_on: bool) {
        let Some(ledger) = self
            .timeline_midi_ledgers
            .get(processor)
            .and_then(Option::as_ref)
        else {
            return;
        };
        let counter =
            &ledger.note_counts[usize::from(channel.min(15)) * 128 + usize::from(key.min(127))];
        let mut count = counter.load(Ordering::Relaxed);
        loop {
            let next = if note_on {
                count.saturating_add(1)
            } else {
                let Some(next) = count.checked_sub(1) else {
                    return;
                };
                next
            };
            match counter.compare_exchange_weak(count, next, Ordering::Relaxed, Ordering::Relaxed) {
                Ok(_) => break,
                Err(observed) => count = observed,
            }
        }
    }

    fn record_timeline_sustain(&self, processor: usize, channel: u8, down: bool) {
        let Some(sustain) = self
            .timeline_midi_ledgers
            .get(processor)
            .and_then(Option::as_ref)
            .map(|ledger| &ledger.sustain)
        else {
            return;
        };
        let bit = 1_u16 << channel.min(15);
        if down {
            sustain.fetch_or(bit, Ordering::Relaxed);
        } else {
            sustain.fetch_and(!bit, Ordering::Relaxed);
        }
    }

    fn record_timeline_controller(&self, processor: usize, channel: u8, kind: MidiEventKind) {
        match kind {
            MidiEventKind::ControlChange {
                controller: 64,
                value,
            } => self.record_timeline_sustain(processor, channel, value >= 64),
            MidiEventKind::ControlChange {
                controller: 123, ..
            } => self.clear_timeline_channel_notes(processor, channel),
            _ => {}
        }
    }

    fn clear_timeline_channel_notes(&self, processor: usize, channel: u8) {
        let Some(ledger) = self
            .timeline_midi_ledgers
            .get(processor)
            .and_then(Option::as_ref)
        else {
            return;
        };
        let first = usize::from(channel.min(15)) * 128;
        for count in &ledger.note_counts[first..first + 128] {
            count.store(0, Ordering::Relaxed);
        }
    }

    fn clear_timeline_notes(&self, processor: usize) {
        if let Some(ledger) = self
            .timeline_midi_ledgers
            .get(processor)
            .and_then(Option::as_ref)
        {
            for count in ledger.note_counts.iter() {
                count.store(0, Ordering::Relaxed);
            }
        }
    }

    /// Sends pending timeline-owned note and sustain releases without affecting
    /// stopped audition notes. Failed sends remain tracked for the next block.
    fn release_timeline_voices(&self, sample_offset: u32) -> bool {
        self.release_timeline_voices_for(sample_offset, 0..self.timeline_midi_ledgers.len())
    }

    fn release_timeline_voices_for(
        &self,
        sample_offset: u32,
        processor_indices: impl Iterator<Item = usize>,
    ) -> bool {
        let mut pending = false;
        for processor_index in processor_indices {
            let Some(ledger) = self.timeline_midi_ledgers[processor_index].as_ref() else {
                continue;
            };
            let processor = &self.processors[processor_index];
            let mut budget = STOP_RELEASE_EVENT_BUDGET;
            let mut send_failed = false;

            let sustained = ledger.sustain.load(Ordering::Relaxed);
            for channel in 0..16_u8 {
                let bit = 1_u16 << channel;
                if sustained & bit == 0 {
                    continue;
                }
                if budget == 0 {
                    pending = true;
                    break;
                }
                let sent = match &processor.processor {
                    CompiledProcessorKind::BuiltIn(_) => {
                        processor.midi_event_scoped(
                            MidiEventKind::ControlChange {
                                controller: 64,
                                value: 0,
                            },
                            channel,
                            false,
                        );
                        true
                    }
                    _ => processor.midi_event_external(
                        self.hosted_chain.as_ref(),
                        MidiEventKind::ControlChange {
                            controller: 64,
                            value: 0,
                        },
                        channel,
                        sample_offset,
                    ),
                };
                if sent {
                    ledger.sustain.fetch_and(!bit, Ordering::Relaxed);
                    budget -= 1;
                } else {
                    pending = true;
                    send_failed = true;
                    break;
                }
            }

            if send_failed || budget == 0 {
                pending = true;
                continue;
            }
            'notes: for channel in 0..16_u8 {
                for key in 0..128_u8 {
                    let count = &ledger.note_counts[usize::from(channel) * 128 + usize::from(key)];
                    while count.load(Ordering::Relaxed) != 0 {
                        if budget == 0 {
                            pending = true;
                            break;
                        }
                        let sent = match &processor.processor {
                            CompiledProcessorKind::BuiltIn(_) => {
                                processor.note_off_scoped(key, channel, false);
                                true
                            }
                            _ => processor.note_off_external(
                                self.hosted_chain.as_ref(),
                                key,
                                channel,
                                sample_offset,
                            ),
                        };
                        if sent {
                            self.record_timeline_note(processor_index, channel, key, false);
                            budget -= 1;
                        } else {
                            pending = true;
                            break 'notes;
                        }
                    }
                    if budget == 0 {
                        break;
                    }
                }
                if budget == 0 {
                    break;
                }
            }
            if ledger
                .note_counts
                .iter()
                .any(|count| count.load(Ordering::Relaxed) != 0)
                || ledger.sustain.load(Ordering::Relaxed) != 0
            {
                pending = true;
            }
        }
        pending
    }

    fn has_live_notes(&self) -> bool {
        self.instrument_processors
            .iter()
            .any(|&processor| self.processors[processor].has_live_notes())
    }

    fn request_live_reset(&self) {
        if self.live_midi_reset.load(Ordering::Acquire) == 0 {
            self.live_builtin_reset_done.store(false, Ordering::Relaxed);
            for progress in &self.live_reset_controls {
                progress.store(0, Ordering::Relaxed);
            }
            self.live_midi_reset.store(1, Ordering::Release);
        }
    }

    fn reset_live_midi(&self, sample_offset: u32) -> bool {
        if !self.live_builtin_reset_done.swap(true, Ordering::AcqRel) {
            for &processor in &self.instrument_processors {
                self.processors[processor].reset_instrument();
                self.clear_timeline_notes(processor);
                if let Some(ledger) = &self.timeline_midi_ledgers[processor] {
                    ledger.sustain.store(0, Ordering::Relaxed);
                }
            }
            // Built-in panic resets all voices. Force a same-block timeline
            // chase so continuous playback immediately restores committed notes.
            self.last_midi_sample.store(i64::MIN, Ordering::Release);
        }
        let mut budget = STOP_RELEASE_EVENT_BUDGET;
        for (index, &processor) in self.external_midi_processors.iter().enumerate() {
            let progress = &self.live_reset_controls[index];
            while progress.load(Ordering::Relaxed) < 32 {
                let next = progress.load(Ordering::Relaxed);
                let channel = next / 2;
                let controller = if next.is_multiple_of(2) { 64 } else { 123 };
                if budget == 0
                    || !self.processors[processor].midi_event_external(
                        self.hosted_chain.as_ref(),
                        MidiEventKind::ControlChange {
                            controller,
                            value: 0,
                        },
                        channel,
                        sample_offset,
                    )
                {
                    return false;
                }
                budget -= 1;
                progress.store(next + 1, Ordering::Relaxed);
            }
        }
        for channel in 0..16_u8 {
            for key in 0..128_u8 {
                let count = &self.live_notes[usize::from(channel) * 128 + usize::from(key)];
                while count.load(Ordering::Relaxed) != 0 {
                    for &processor in &self.external_midi_processors {
                        if budget == 0
                            || !self.processors[processor].note_off_external(
                                self.hosted_chain.as_ref(),
                                key,
                                channel,
                                sample_offset,
                            )
                        {
                            return false;
                        }
                        budget -= 1;
                    }
                    // No external sends still needs a bounded operation count.
                    if self.external_midi_processors.is_empty() {
                        if budget == 0 {
                            return false;
                        }
                        budget -= 1;
                    }
                    count.store(count.load(Ordering::Relaxed) - 1, Ordering::Relaxed);
                }
            }
        }
        true
    }

    fn note_ons_at(&self, sample: i64) -> &[CompiledMidiNote] {
        let range = equal_sample_range_by(&self.midi_notes, sample, |note| note.start_sample);
        &self.midi_notes[range]
    }

    fn note_off_indices_at(&self, sample: i64) -> &[usize] {
        let range = equal_sample_range_by(&self.midi_note_off_indices, sample, |&index| {
            self.midi_notes[index].end_sample
        });
        &self.midi_note_off_indices[range]
    }

    fn midi_events_at(&self, sample: i64) -> &[CompiledMidiEvent] {
        let range = equal_sample_range_by(&self.midi_events, sample, |event| event.sample);
        &self.midi_events[range]
    }

    fn render_sample_pre_fader(
        &self,
        timeline_sample: i64,
        tempo: f64,
        note_chase_enabled: bool,
        mode: SourceRenderMode,
        left: &mut f32,
        right: &mut f32,
    ) {
        let mut track_left = 0.0;
        let mut track_right = 0.0;
        let source_sample = timeline_sample
            .saturating_sub(i64::from(self.compensated_delay.load(Ordering::Acquire)));
        if !mode.idle {
            for clip in &self.clips {
                clip.render_sample(
                    source_sample,
                    mode.offline,
                    &mut track_left,
                    &mut track_right,
                );
            }
            if !self.instrument_processors.is_empty() {
                let previous = self.last_midi_sample.swap(source_sample, Ordering::AcqRel);
                self.dispatch_builtin_midi(
                    source_sample,
                    note_chase_enabled,
                    previous.checked_add(1) != Some(source_sample),
                );
            } else {
                for note in &self.midi_notes {
                    note.render_sample(
                        source_sample,
                        self.sample_rate,
                        &mut track_left,
                        &mut track_right,
                    );
                }
            }
        }
        for lane in &self.automation {
            if let Some(value) = lane.rendered_value(timeline_sample.max(0) as u64) {
                self.processors[lane.processor].set_parameter_rt(
                    self.hosted_chain.as_ref(),
                    &lane.parameter,
                    value,
                    0,
                );
            }
        }
        for processor in &self.processors {
            if processor.is_bypassed() {
                continue;
            }
            processor.set_tempo(tempo);
            processor.process_frame(&mut track_left, &mut track_right);
        }
        *left += track_left;
        *right += track_right;
    }

    /// Sends timeline MIDI at `source_sample` to built-in instruments.
    fn dispatch_builtin_midi(
        &self,
        source_sample: i64,
        note_chase_enabled: bool,
        discontinuous: bool,
    ) {
        let mut chase = discontinuous;
        if discontinuous && !self.resume_after_stop.load(Ordering::Acquire) && self.has_live_notes()
        {
            self.pending_builtin_midi_reset
                .store(true, Ordering::Release);
        }
        if self.pending_builtin_midi_reset.load(Ordering::Acquire) {
            let pending =
                self.release_timeline_voices_for(0, self.instrument_processors.iter().copied());
            self.pending_builtin_midi_reset
                .store(pending, Ordering::Release);
            if pending {
                return;
            }
            chase = true;
        }
        if chase {
            if !self.resume_after_stop.load(Ordering::Acquire) && !self.has_live_notes() {
                for &processor in &self.instrument_processors {
                    self.processors[processor].reset_instrument();
                    self.clear_timeline_notes(processor);
                    if let Some(ledger) = self.timeline_midi_ledgers[processor].as_ref() {
                        ledger.sustain.store(0, Ordering::Relaxed);
                    }
                }
            }
            self.for_each_controller_chase(source_sample, |channel, kind| {
                for &processor in &self.instrument_processors {
                    self.processors[processor].midi_event_scoped(kind, channel, false);
                    self.record_timeline_controller(processor, channel, kind);
                }
            });
            if note_chase_enabled {
                for note in &self.midi_notes {
                    if note.active_at(source_sample) {
                        for &processor in &self.instrument_processors {
                            self.processors[processor].note_on_scoped(
                                note.key,
                                note.velocity,
                                note.channel,
                                false,
                            );
                            self.record_timeline_note(processor, note.channel, note.key, true);
                        }
                    }
                }
            }
        }
        for event in self.midi_events_at(source_sample) {
            if event.event_at(source_sample) {
                for &processor in &self.instrument_processors {
                    self.processors[processor].midi_event_scoped(event.kind, event.channel, false);
                    self.record_timeline_controller(processor, event.channel, event.kind);
                }
            }
        }
        for &note_index in self.note_off_indices_at(source_sample) {
            let note = &self.midi_notes[note_index];
            for &processor in &self.instrument_processors {
                self.processors[processor].note_off_scoped(note.key, note.channel, false);
                self.record_timeline_note(processor, note.channel, note.key, false);
            }
        }
        for note in self.note_ons_at(source_sample) {
            if !note.muted.load(Ordering::Acquire) {
                for &processor in &self.instrument_processors {
                    self.processors[processor].note_on_scoped(
                        note.key,
                        note.velocity,
                        note.channel,
                        false,
                    );
                    self.record_timeline_note(processor, note.channel, note.key, true);
                }
            }
        }
    }

    /// Renders one source frame of a staged track into its plane.
    ///
    /// Sources, MIDI and the built-ins before the first sandbox run per sample,
    /// exactly like an unstaged track; the rest of the chain runs per block in
    /// [`CompiledGraph::run_stages`].
    fn render_staged_source_sample(
        &self,
        staged: &StagedChain,
        timeline_sample: i64,
        frame_offset: usize,
        tempo: f64,
        note_chase_enabled: bool,
        mode: SourceRenderMode,
    ) {
        // Mute and solo silence a track at the mix point, never at its chain
        // input, so the chain stays tied to the timeline (phase 0086).
        let mut left = 0.0;
        let mut right = 0.0;
        let source_sample = timeline_sample
            .saturating_sub(i64::from(self.compensated_delay.load(Ordering::Acquire)));
        if !mode.idle {
            let discontinuous = if self.instrument_processors.is_empty()
                && self.external_midi_processors.is_empty()
            {
                false
            } else {
                let previous = self.last_midi_sample.swap(source_sample, Ordering::AcqRel);
                previous.checked_add(1) != Some(source_sample)
            };
            self.queue_external_midi_events_at(
                source_sample,
                frame_offset,
                note_chase_enabled,
                discontinuous,
            );
            for clip in &self.clips {
                clip.render_sample(source_sample, mode.offline, &mut left, &mut right);
            }
            if !self.instrument_processors.is_empty() {
                self.dispatch_builtin_midi(source_sample, note_chase_enabled, discontinuous);
            } else if !self.has_external_instrument {
                for note in &self.midi_notes {
                    note.render_sample(source_sample, self.sample_rate, &mut left, &mut right);
                }
            }
        }
        for lane in self
            .automation
            .iter()
            .filter(|lane| lane.processor < staged.first_foreign)
        {
            if let Some(value) = lane.rendered_value(timeline_sample.max(0) as u64) {
                self.processors[lane.processor].set_parameter_rt(None, &lane.parameter, value, 0);
            }
        }
        self.apply_staged_foreign_automation(staged, timeline_sample, frame_offset);
        for processor in &self.processors[..staged.first_foreign] {
            if processor.is_bypassed() {
                continue;
            }
            processor.set_tempo(tempo);
            processor.process_frame(&mut left, &mut right);
        }
        crate::bus_stage::store(&staged.plane_left, frame_offset, left);
        crate::bus_stage::store(&staged.plane_right, frame_offset, right);
    }

    /// Queues automation for this frame to the sandboxes of a staged chain.
    fn apply_staged_foreign_automation(
        &self,
        staged: &StagedChain,
        timeline_sample: i64,
        frame_offset: usize,
    ) {
        for lane in self.automation.iter().filter(|lane| {
            lane.processor >= staged.first_foreign
                && matches!(
                    self.processors[lane.processor].processor,
                    CompiledProcessorKind::SandboxGain(_)
                )
        }) {
            if let Some(value) = lane.rendered_value(timeline_sample.max(0) as u64) {
                self.processors[lane.processor].set_parameter_rt(
                    None,
                    &lane.parameter,
                    value,
                    frame_offset as u32,
                );
            }
        }
    }

    fn process_input_sample_pre_fader(
        &self,
        timeline_sample: i64,
        tempo: f64,
        left: &mut f32,
        right: &mut f32,
    ) {
        for lane in &self.automation {
            if let Some(value) = lane.rendered_value(timeline_sample.max(0) as u64) {
                self.processors[lane.processor].set_parameter_rt(
                    self.hosted_chain.as_ref(),
                    &lane.parameter,
                    value,
                    0,
                );
            }
        }
        for processor in &self.processors {
            processor.set_tempo(tempo);
            processor.process_frame(left, right);
        }
    }

    fn set_hosted_input_sample(
        &self,
        timeline_sample: i64,
        frame_offset: usize,
        left: f32,
        right: f32,
    ) {
        let Some(chain) = &self.hosted_chain else {
            return;
        };
        for lane in &self.automation {
            if let Some(value) = lane.rendered_value(timeline_sample.max(0) as u64) {
                self.processors[lane.processor].set_parameter_rt(
                    Some(chain),
                    &lane.parameter,
                    value,
                    frame_offset as u32,
                );
            }
        }
        let _ = chain.set_input_frame(frame_offset, left, right);
    }

    fn render_hosted_input_sample(
        &self,
        timeline_sample: i64,
        frame_offset: usize,
        note_chase_enabled: bool,
        idle: bool,
        offline: bool,
    ) {
        let Some(chain) = &self.hosted_chain else {
            return;
        };
        let mut left = 0.0;
        let mut right = 0.0;
        let source_sample = timeline_sample
            .saturating_sub(i64::from(self.compensated_delay.load(Ordering::Acquire)));
        if !idle {
            self.queue_external_midi_events(source_sample, frame_offset, note_chase_enabled);
            for clip in &self.clips {
                clip.render_sample(source_sample, offline, &mut left, &mut right);
            }
            if !self.has_external_instrument {
                for note in &self.midi_notes {
                    note.render_sample(source_sample, self.sample_rate, &mut left, &mut right);
                }
            }
        }
        for lane in &self.automation {
            if let Some(value) = lane.rendered_value(timeline_sample.max(0) as u64) {
                self.processors[lane.processor].set_parameter_rt(
                    Some(chain),
                    &lane.parameter,
                    value,
                    frame_offset as u32,
                );
            }
        }
        let _ = chain.set_input_frame(frame_offset, left, right);
    }

    fn queue_external_midi_events(
        &self,
        source_sample: i64,
        frame_offset: usize,
        note_chase_enabled: bool,
    ) {
        if self.external_midi_processors.is_empty() {
            return;
        }
        let previous = self.last_midi_sample.swap(source_sample, Ordering::AcqRel);
        self.queue_external_midi_events_at(
            source_sample,
            frame_offset,
            note_chase_enabled,
            previous.checked_add(1) != Some(source_sample),
        );
    }

    fn queue_external_midi_events_at(
        &self,
        source_sample: i64,
        frame_offset: usize,
        note_chase_enabled: bool,
        discontinuous: bool,
    ) {
        if self.external_midi_processors.is_empty() {
            return;
        }
        let sample_offset = frame_offset as u32;
        if discontinuous && !self.resume_after_stop.load(Ordering::Acquire) {
            // A graph may have been recompiled after a clip/key was removed.
            // Release the ledger carried by each retained processor instead
            // of reconstructing held notes from the new timeline.
            self.pending_external_midi_reset
                .store(true, Ordering::Release);
        }
        let mut chase_after_reset = discontinuous;
        if self.pending_external_midi_reset.load(Ordering::Acquire) {
            let pending = self.release_timeline_voices_for(
                sample_offset,
                self.external_midi_processors.iter().copied(),
            );
            self.pending_external_midi_reset
                .store(pending, Ordering::Release);
            if pending {
                return;
            }
            // The discontinuity's first sample may have been skipped while old
            // notes were pending. Chase the current sample once after release.
            chase_after_reset = true;
        }
        if chase_after_reset {
            self.for_each_controller_chase(source_sample, |channel, kind| {
                for &processor in &self.external_midi_processors {
                    let sent = self.processors[processor].midi_event_external(
                        self.hosted_chain.as_ref(),
                        kind,
                        channel,
                        sample_offset,
                    );
                    if sent {
                        self.record_timeline_controller(processor, channel, kind);
                    }
                }
            });
            if note_chase_enabled {
                for note in &self.midi_notes {
                    if note.active_at(source_sample) {
                        for &processor in &self.external_midi_processors {
                            let sent = self.processors[processor].note_on_external(
                                self.hosted_chain.as_ref(),
                                note.key,
                                note.velocity,
                                note.channel,
                                sample_offset,
                            );
                            if sent {
                                self.record_timeline_note(processor, note.channel, note.key, true);
                            }
                        }
                    }
                }
            }
        }
        for event in self.midi_events_at(source_sample) {
            if event.event_at(source_sample) {
                for &processor in &self.external_midi_processors {
                    let sent = self.processors[processor].midi_event_external(
                        self.hosted_chain.as_ref(),
                        event.kind,
                        event.channel,
                        sample_offset,
                    );
                    if sent {
                        self.record_timeline_controller(processor, event.channel, event.kind);
                    }
                }
            }
        }
        for &note_index in self.note_off_indices_at(source_sample) {
            let note = &self.midi_notes[note_index];
            for &processor in &self.external_midi_processors {
                let sent = self.processors[processor].note_off_external(
                    self.hosted_chain.as_ref(),
                    note.key,
                    note.channel,
                    sample_offset,
                );
                if sent {
                    self.record_timeline_note(processor, note.channel, note.key, false);
                }
            }
        }
        for note in self.note_ons_at(source_sample) {
            if !note.muted.load(Ordering::Acquire) {
                for &processor in &self.external_midi_processors {
                    let sent = self.processors[processor].note_on_external(
                        self.hosted_chain.as_ref(),
                        note.key,
                        note.velocity,
                        note.channel,
                        sample_offset,
                    );
                    if sent {
                        self.record_timeline_note(processor, note.channel, note.key, true);
                    }
                }
            }
        }
    }

    fn for_each_controller_chase(
        &self,
        source_sample: i64,
        dispatch: impl FnMut(u8, MidiEventKind),
    ) {
        for_each_controller_chase(&self.midi_events, source_sample, dispatch);
    }

    fn apply_mix(&self, timeline_sample: i64, left: &mut f32, right: &mut f32) {
        if self.mute.load(Ordering::Acquire) || !self.audible_by_solo.load(Ordering::Acquire) {
            *left = 0.0;
            *right = 0.0;
            return;
        }
        let target_gain = f64::from_bits(self.gain_db_bits.load(Ordering::Acquire));
        let target_pan = f64::from_bits(self.pan_bits.load(Ordering::Acquire));
        let remaining = self.mix_ramp_remaining.load(Ordering::Acquire);
        let (mut gain, mut pan) = if remaining == 0 {
            (db_to_gain(target_gain), target_pan)
        } else {
            let gain_db = f64::from_bits(self.current_gain_db_bits.load(Ordering::Relaxed));
            let pan = f64::from_bits(self.current_pan_bits.load(Ordering::Relaxed));
            let current_gain = db_to_gain(gain_db);
            let target_linear_gain = db_to_gain(target_gain);
            let next_gain = current_gain + (target_linear_gain - current_gain) / remaining as f32;
            let next_gain_db = 20.0 * f64::from(next_gain.max(f32::MIN_POSITIVE)).log10();
            let next_pan = pan + (target_pan - pan) / f64::from(remaining);
            self.current_gain_db_bits
                .store(next_gain_db.to_bits(), Ordering::Relaxed);
            self.current_pan_bits
                .store(next_pan.to_bits(), Ordering::Relaxed);
            self.mix_ramp_remaining
                .store(remaining - 1, Ordering::Release);
            (next_gain, next_pan)
        };
        let sample = timeline_sample.max(0) as u64;
        for automation in &self.track_automation {
            let Some(value) = automation.values.rendered_value(sample) else {
                continue;
            };
            match automation.kind {
                CompiledTrackParamKind::Fader => gain = db_to_gain(value),
                CompiledTrackParamKind::Pan => pan = value.clamp(-1.0, 1.0),
            }
        }
        let pan = pan as f32;
        let left_pan = if pan > 0.0 { 1.0 - pan } else { 1.0 };
        let right_pan = if pan < 0.0 { 1.0 + pan } else { 1.0 };
        *left = apply_gain(*left, gain * left_pan);
        *right = apply_gain(*right, gain * right_pan);
        // A processor that diverges (NaN/±inf) must not poison the whole master sum:
        // NaN + x = NaN would otherwise silence every other track. Branch-only, RT-safe.
        if !left.is_finite() {
            *left = 0.0;
        }
        if !right.is_finite() {
            *right = 0.0;
        }
        atomic_max_f32(&self.peak_left_bits, left.abs());
        atomic_max_f32(&self.peak_right_bits, right.abs());
    }
}

fn atomic_max_f32(target: &std::sync::atomic::AtomicU32, value: f32) {
    let value = if value.is_finite() { value } else { 0.0 };
    let bits = value.to_bits();
    let mut current = target.load(Ordering::Relaxed);
    while value > f32::from_bits(current) {
        match target.compare_exchange_weak(current, bits, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => break,
            Err(observed) => current = observed,
        }
    }
}

/// Built-in processors carried over from the currently published graph.
///
/// A structural edit (inserting an effect, reordering a chain, changing a clip)
/// compiles a brand new graph, and before phase 0086 that meant brand new
/// processors: a reverb tail, a delay line, and every detector state died on any
/// structural change made while the user was listening. Built-in processors use
/// interior mutability and are only ever rendered by one graph at a time, so the
/// new graph can adopt the live instance instead of building a fresh one.
///
/// Unchanged sandbox processors are retained too, so unrelated edits preserve
/// native windows and live state. Hosted CLAP chains remain independently owned.
///
/// An adopted processor is the one the callback is rendering right now, and a
/// compile may be building a graph that is never published — a proposal, a batch
/// the CommandBus goes on to refuse, a compile that fails further down. Adoption
/// is therefore only offered when every parameter the compile would write already
/// holds that value, so compiling can never be audible; publishing is (phase 0086
/// pre-commit review).
#[derive(Default)]
pub struct BuiltinProcessorPool {
    entries: HashMap<InstanceId, PooledProcessor>,
    clip_readers: HashMap<float_core::ClipId, PooledClipReader>,
    transport_sample: Option<i64>,
    track_delays: HashMap<TrackId, u32>,
    foreign: HashMap<InstanceId, PooledForeignProcessor>,
    allow_foreign_mutable_updates: bool,
}

struct PooledClipReader {
    buffer: MediaBuffer,
    cursor: MediaCursor,
    timeline_start: i64,
    timeline_len: usize,
    source_start: usize,
    source_len: usize,
    reversed: bool,
    looped: bool,
}

struct PooledForeignProcessor {
    effect: float_core::EffectInstance,
    sample_rate: u32,
    processor: Arc<SandboxGainChain>,
    timeline_midi_ledger: Arc<TimelineMidiLedger>,
}

struct PooledProcessor {
    plugin_id: String,
    sample_rate: u32,
    /// Parameters the processor holds, or `None` when they cannot be predicted.
    live_params: Option<BTreeMap<String, f64>>,
    /// ADR-0090: media the processor was built with. A changed assignment means
    /// a different instrument, so the processor cannot be adopted.
    media_slots: Vec<Option<float_core::MediaId>>,
    processor: Arc<RtPluginProcessor>,
    timeline_midi_ledger: Option<Arc<TimelineMidiLedger>>,
}

impl BuiltinProcessorPool {
    /// Removes built-in processors while retaining reusable foreign instances.
    ///
    /// Proposal compilation may reuse an unchanged sandboxed plug-in, avoiding
    /// an expensive child restart, but must not adopt mutable built-in DSP state:
    /// compiling a draft that is later rejected cannot affect live audio.
    pub fn without_builtins(mut self) -> Self {
        self.entries.clear();
        self
    }

    /// Allows commit-time adoption when only enabled state or existing parameter
    /// values changed. The caller must apply parameter changes after publication.
    /// Proposal compilation must keep this disabled.
    pub(crate) fn with_foreign_mutable_updates(mut self) -> Self {
        self.allow_foreign_mutable_updates = true;
        self
    }

    /// Removes foreign processors which the caller explicitly wants to recreate.
    ///
    /// Keeping the rest of the pool lets a targeted retry replace one sandbox
    /// generation without restarting healthy plug-ins elsewhere in the project.
    pub fn without_foreign_instances(
        mut self,
        instances: impl IntoIterator<Item = InstanceId>,
    ) -> Self {
        for instance in instances {
            self.foreign.remove(&instance);
        }
        self
    }

    fn adopt_foreign(
        &self,
        effect: &float_core::EffectInstance,
        sample_rate: u32,
        block_frames: usize,
    ) -> Option<(Arc<SandboxGainChain>, Arc<TimelineMidiLedger>)> {
        let entry = self.foreign.get(&effect.id())?;
        let same_processor_identity = entry.effect.plugin_id() == effect.plugin_id()
            && entry.effect.stable_slot_id() == effect.stable_slot_id()
            && entry.effect.state_ref() == effect.state_ref()
            && entry.effect.latency_samples() == effect.latency_samples()
            && entry.effect.media_slots() == effect.media_slots();
        let same_mutable_parameter_shape = entry.effect.params().keys().eq(effect.params().keys());
        let mutable_state_changed =
            entry.effect.enabled() != effect.enabled() || entry.effect.params() != effect.params();
        (same_processor_identity
            && (entry.effect == *effect
                || (self.allow_foreign_mutable_updates
                    && same_mutable_parameter_shape
                    && mutable_state_changed))
            && entry.sample_rate == sample_rate
            && entry.processor.block_frames() >= block_frames)
            .then(|| {
                (
                    Arc::clone(&entry.processor),
                    Arc::clone(&entry.timeline_midi_ledger),
                )
            })
    }

    /// Returns the live processor for one effect instance, if it still matches.
    ///
    /// The plug-in id and sample rate must agree: a re-instantiated effect or a
    /// sample-rate change has to build a processor from scratch. The parameters
    /// must agree too, so that adopting writes nothing: an effect whose values
    /// this compile changes is rebuilt instead, and only the publish of the new
    /// graph makes that change audible.
    fn adopt(
        &self,
        instance: InstanceId,
        plugin_id: &str,
        sample_rate: u32,
        params: &BTreeMap<String, f64>,
        media_slots: &[Option<float_core::MediaId>],
    ) -> Option<Arc<RtPluginProcessor>> {
        let entry = self.entries.get(&instance)?;
        (entry.plugin_id == plugin_id
            && entry.sample_rate == sample_rate
            && entry.live_params.as_ref() == Some(params)
            && entry.media_slots == media_slots)
            .then(|| Arc::clone(&entry.processor))
    }

    /// Returns whether a built-in processor for `instance` is offered for adoption.
    pub fn offers_builtin(&self, instance: InstanceId) -> bool {
        self.entries.contains_key(&instance)
    }

    /// Returns true when nothing can be adopted from this pool.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty() && self.foreign.is_empty()
    }
}

struct CompiledProcessor {
    instance_id: InstanceId,
    /// Plug-in identifier, kept for control-side processor reuse. Never read on RT.
    plugin_id: String,
    latency_samples: std::sync::atomic::AtomicU32,
    /// RT-visible bypass, so `SetEffectEnabled` never has to rebuild the graph.
    ///
    /// A bypassed processor keeps its instance and its DSP memory; it just stops
    /// being fed. Compiling the effect away instead would destroy that memory on
    /// every toggle (phase 0086).
    bypassed: AtomicBool,
    processor: CompiledProcessorKind,
    /// Timeline-owned MIDI state for instruments and MIDI-capable plug-ins.
    /// The pool carries this ledger with retained foreign processor instances.
    timeline_midi_ledger: Option<Arc<TimelineMidiLedger>>,
    /// Editor metering captured around built-in processing; `None` for hosted processors.
    meter: Option<Arc<crate::metering::InstanceMeterTap>>,
    /// Set when an editor preview wrote a value the committed project does not hold,
    /// so the next compile rebuilds this processor instead of adopting it.
    previewed: AtomicBool,
}

struct TimelineMidiLedger {
    note_counts: Box<[AtomicU32; TIMELINE_MIDI_NOTE_STATES]>,
    sustain: AtomicU16,
}

impl TimelineMidiLedger {
    fn new() -> Self {
        Self {
            note_counts: Box::new(std::array::from_fn(|_| AtomicU32::new(0))),
            sustain: AtomicU16::new(0),
        }
    }
}

fn for_each_controller_chase(
    events: &[CompiledMidiEvent],
    source_sample: i64,
    mut dispatch: impl FnMut(u8, MidiEventKind),
) {
    let mut active_channels = [false; 16];
    active_channels[0] = true;
    for event in events {
        active_channels[usize::from(event.channel.min(15))] = true;
    }
    for channel in 0..16 {
        if !active_channels[usize::from(channel)] {
            continue;
        }
        dispatch(channel, MidiEventKind::PitchBend { value: 8_192 });
        let mut pitch = None;
        let mut pressure = None;
        let mut program = None;
        for event in events.iter().filter(|event| {
            event.channel == channel
                && event.sample < source_sample
                && !event.muted.load(Ordering::Acquire)
        }) {
            match event.kind {
                MidiEventKind::PitchBend { .. } => pitch = Some(event.kind),
                MidiEventKind::ChannelPressure { .. } => pressure = Some(event.kind),
                MidiEventKind::ProgramChange { .. } => program = Some(event.kind),
                MidiEventKind::ControlChange { .. } => {}
            }
        }
        if let Some(kind) = pitch {
            dispatch(channel, kind);
        }
        dispatch(channel, MidiEventKind::ChannelPressure { value: 0 });
        if let Some(kind) = pressure {
            dispatch(channel, kind);
        }
        if let Some(kind) = program {
            dispatch(channel, kind);
        }
        for (index, event) in events.iter().enumerate() {
            let MidiEventKind::ControlChange { controller, .. } = event.kind else {
                continue;
            };
            if event.channel != channel
                || events[..index].iter().any(|previous| {
                    previous.channel == channel
                        && matches!(previous.kind,
                    MidiEventKind::ControlChange { controller: previous_controller, .. }
                        if previous_controller == controller)
                })
            {
                continue;
            }
            dispatch(
                channel,
                MidiEventKind::ControlChange {
                    controller,
                    value: 0,
                },
            );
            let latest = events
                .iter()
                .filter(|candidate| {
                    candidate.channel == channel
                        && candidate.sample < source_sample
                        && !candidate.muted.load(Ordering::Acquire)
                        && matches!(candidate.kind,
                        MidiEventKind::ControlChange { controller: candidate_controller, .. }
                            if candidate_controller == controller)
                })
                .last()
                .map(|candidate| candidate.kind);
            if let Some(kind) = latest {
                dispatch(channel, kind);
            }
        }
    }
}

enum CompiledProcessorKind {
    BuiltIn(Arc<RtPluginProcessor>),
    SandboxGain(Arc<SandboxGainChain>),
    Hosted {
        chain_index: usize,
        kind: HostedProcessorKind,
    },
}

fn midi_event_bytes(kind: MidiEventKind, channel: u8) -> [u8; 3] {
    let channel = channel.min(15);
    match kind {
        MidiEventKind::PitchBend { value } => {
            let value = value.min(16_383);
            [
                0xE0 | channel,
                (value & 0x7f) as u8,
                ((value >> 7) & 0x7f) as u8,
            ]
        }
        MidiEventKind::ControlChange { controller, value } => {
            [0xB0 | channel, controller.min(127), value.min(127)]
        }
        MidiEventKind::ChannelPressure { value } => [0xD0 | channel, value.min(127), 0],
        MidiEventKind::ProgramChange { program } => [0xC0 | channel, program.min(127), 0],
    }
}

impl CompiledProcessor {
    fn matches_hosted_automation_parameter(
        &self,
        parameter: crate::event::RtPluginParameter,
        lane_parameter: &str,
    ) -> bool {
        let crate::event::RtPluginParameter::ClapParamId(id) = parameter else {
            return false;
        };
        matches!(&self.processor, CompiledProcessorKind::Hosted { kind, .. }
            if kind.parameter_id(lane_parameter) == Some(id))
    }

    fn parameter_requires_output_transition(&self, parameter: &str) -> bool {
        match &self.processor {
            CompiledProcessorKind::BuiltIn(processor) => {
                !processor.parameter_is_smoothed(parameter)
            }
            CompiledProcessorKind::SandboxGain(_) | CompiledProcessorKind::Hosted { .. } => true,
        }
    }

    fn parameter_affects_latency(&self, parameter: &str) -> bool {
        match &self.processor {
            CompiledProcessorKind::BuiltIn(processor) => {
                processor.parameter_affects_latency(parameter)
            }
            CompiledProcessorKind::SandboxGain(_) | CompiledProcessorKind::Hosted { .. } => false,
        }
    }

    fn is_instrument(&self) -> bool {
        matches!(&self.processor, CompiledProcessorKind::BuiltIn(processor) if processor.is_instrument())
    }

    fn note_on_scoped(&self, note: u8, velocity: u8, channel: u8, live: bool) {
        if let CompiledProcessorKind::BuiltIn(processor) = &self.processor {
            processor.note_on_scoped(note, velocity, channel, live);
        }
    }

    fn note_off_scoped(&self, note: u8, channel: u8, live: bool) {
        if let CompiledProcessorKind::BuiltIn(processor) = &self.processor {
            processor.note_off_scoped(note, channel, live);
        }
    }

    fn has_live_notes(&self) -> bool {
        matches!(&self.processor, CompiledProcessorKind::BuiltIn(processor) if processor.has_live_notes())
    }

    fn midi_event_scoped(&self, kind: MidiEventKind, channel: u8, live: bool) {
        if let CompiledProcessorKind::BuiltIn(processor) = &self.processor {
            match kind {
                MidiEventKind::PitchBend { value } => processor.pitch_bend(value.min(16_383)),
                MidiEventKind::ControlChange { controller, value } => {
                    processor.control_change_scoped(
                        controller.min(127),
                        value.min(127),
                        channel,
                        live,
                    );
                }
                MidiEventKind::ChannelPressure { value } => {
                    processor.channel_pressure(value.min(127));
                }
                MidiEventKind::ProgramChange { .. } => {}
            }
        }
    }

    fn midi_event_external(
        &self,
        hosted_chain: Option<&RetainedClapChain>,
        kind: MidiEventKind,
        channel: u8,
        sample_offset: u32,
    ) -> bool {
        let data = midi_event_bytes(kind, channel);
        match &self.processor {
            CompiledProcessorKind::Hosted { chain_index, .. } => {
                hosted_chain.is_some_and(|chain| {
                    chain.push_midi_event(
                        *chain_index,
                        RetainedMidiEvent {
                            sample_offset,
                            channel,
                            message: RetainedMidiMessage::Raw(data),
                        },
                    )
                })
            }
            CompiledProcessorKind::SandboxGain(processor) => {
                processor.push_midi_event(float_plugin_sandbox::SandboxMidiEvent {
                    sample_offset,
                    data,
                })
            }
            CompiledProcessorKind::BuiltIn(_) => false,
        }
    }

    fn note_on_external(
        &self,
        hosted_chain: Option<&RetainedClapChain>,
        note: u8,
        velocity: u8,
        channel: u8,
        sample_offset: u32,
    ) -> bool {
        match &self.processor {
            CompiledProcessorKind::Hosted { chain_index, .. } => {
                hosted_chain.is_some_and(|chain| {
                    chain.push_note_event(
                        *chain_index,
                        RetainedNoteEvent {
                            sample_offset,
                            channel,
                            key: note,
                            velocity,
                            note_on: true,
                        },
                    )
                })
            }
            CompiledProcessorKind::SandboxGain(processor) => {
                processor.push_note_event(float_plugin_sandbox::SandboxNoteEvent {
                    channel,
                    sample_offset,
                    key: note,
                    velocity,
                    note_on: true,
                })
            }
            CompiledProcessorKind::BuiltIn(_) => false,
        }
    }

    fn note_off_external(
        &self,
        hosted_chain: Option<&RetainedClapChain>,
        note: u8,
        channel: u8,
        sample_offset: u32,
    ) -> bool {
        match &self.processor {
            CompiledProcessorKind::Hosted { chain_index, .. } => {
                hosted_chain.is_some_and(|chain| {
                    chain.push_note_event(
                        *chain_index,
                        RetainedNoteEvent {
                            sample_offset,
                            channel,
                            key: note,
                            velocity: 0,
                            note_on: false,
                        },
                    )
                })
            }
            CompiledProcessorKind::SandboxGain(processor) => {
                processor.push_note_event(float_plugin_sandbox::SandboxNoteEvent {
                    channel,
                    sample_offset,
                    key: note,
                    velocity: 0,
                    note_on: false,
                })
            }
            CompiledProcessorKind::BuiltIn(_) => false,
        }
    }

    fn reset_instrument(&self) {
        if let CompiledProcessorKind::BuiltIn(processor) = &self.processor {
            processor.reset_instrument();
        }
    }

    fn reset_for_offline_render(&self) -> Result<(), GraphCompileError> {
        match &self.processor {
            CompiledProcessorKind::BuiltIn(processor) => {
                processor.reset_state();
            }
            CompiledProcessorKind::SandboxGain(processor) => {
                processor.reset_for_offline_render().map_err(|error| {
                    GraphCompileError::PluginStateCapture {
                        instance: self.instance_id,
                        message: format!("offline processor reset failed: {error}"),
                    }
                })?
            }
            CompiledProcessorKind::Hosted { .. } => {}
        }
        Ok(())
    }

    fn set_tempo(&self, bpm: f64) {
        if let CompiledProcessorKind::BuiltIn(processor) = &self.processor {
            processor.set_tempo(bpm);
        }
    }

    fn latency_samples(&self) -> u32 {
        self.latency_samples.load(Ordering::Acquire)
    }

    fn is_bypassed(&self) -> bool {
        self.bypassed.load(Ordering::Acquire)
    }

    fn set_bypassed(&self, bypassed: bool) {
        self.bypassed.store(bypassed, Ordering::Release);
    }

    fn set_parameter_event_rt(
        &self,
        hosted_chain: Option<&RetainedClapChain>,
        parameter: crate::event::RtPluginParameter,
        value: f64,
        sample_offset: u32,
    ) -> bool {
        if let Some(parameter) = parameter.builtin_id() {
            return self.set_parameter_rt(hosted_chain, parameter, value, sample_offset);
        }
        match (&self.processor, parameter) {
            (
                CompiledProcessorKind::SandboxGain(processor),
                crate::event::RtPluginParameter::Vst3ParamId(parameter_id)
                | crate::event::RtPluginParameter::AuParamId(parameter_id),
            ) => processor.push_parameter_event(SandboxParameterEvent {
                sample_offset,
                parameter_id,
                value,
            }),
            (
                CompiledProcessorKind::Hosted { chain_index, .. },
                crate::event::RtPluginParameter::ClapParamId(parameter_id),
            ) => hosted_chain.is_some_and(|chain| {
                chain.push_parameter_event(
                    *chain_index,
                    RetainedParameterEvent {
                        sample_offset,
                        parameter_id,
                        value,
                    },
                )
            }),
            _ => false,
        }
    }

    fn set_parameter_rt(
        &self,
        hosted_chain: Option<&RetainedClapChain>,
        parameter: &str,
        value: f64,
        sample_offset: u32,
    ) -> bool {
        match &self.processor {
            CompiledProcessorKind::BuiltIn(processor) => {
                let changed = processor.set_parameter_rt(parameter, value);
                if changed {
                    self.latency_samples
                        .store(processor.latency_samples(), Ordering::Release);
                }
                changed
            }
            CompiledProcessorKind::SandboxGain(processor) => {
                let parameter_id = if parameter == "gain" {
                    0
                } else if let Some(id_str) = parameter.strip_prefix("vst3:") {
                    let Ok(id) = id_str.parse::<u32>() else {
                        return false;
                    };
                    id
                } else {
                    let Ok(id) = parameter.parse::<u32>() else {
                        return false;
                    };
                    id
                };
                processor.push_parameter_event(SandboxParameterEvent {
                    sample_offset,
                    parameter_id,
                    value,
                })
            }
            CompiledProcessorKind::Hosted { chain_index, kind } => {
                let Some(parameter_id) = kind.parameter_id(parameter) else {
                    return false;
                };
                hosted_chain.is_some_and(|chain| {
                    chain.push_parameter_event(
                        *chain_index,
                        RetainedParameterEvent {
                            sample_offset,
                            parameter_id,
                            value,
                        },
                    )
                })
            }
        }
    }

    fn process_frame(&self, left: &mut f32, right: &mut f32) {
        match &self.processor {
            CompiledProcessorKind::BuiltIn(processor) => {
                if let Some(meter) = &self.meter {
                    meter.capture_input(*left, *right);
                    processor.process_frame(left, right);
                    meter.capture_output(*left, *right);
                } else {
                    processor.process_frame(left, right);
                }
            }
            CompiledProcessorKind::SandboxGain(_) => {}
            CompiledProcessorKind::Hosted { .. } => {}
        }
    }

    /// Drains the processor into every reader's hold, then takes `reader`'s share.
    fn take_gain_reduction(&self, reader: crate::metering::GainReductionReader) -> Option<f32> {
        let gain = match &self.processor {
            CompiledProcessorKind::BuiltIn(processor) => processor.take_gain_reduction()?,
            CompiledProcessorKind::SandboxGain(_) | CompiledProcessorKind::Hosted { .. } => {
                return None;
            }
        };
        Some(match &self.meter {
            Some(meter) => {
                meter.fold_gain_reduction(gain);
                meter.take_gain_reduction(reader)
            }
            None => gain,
        })
    }
}

#[derive(Clone, Copy)]
enum HostedProcessorKind {
    Eq,
    Compressor,
}

impl HostedProcessorKind {
    fn from_plugin_id(plugin_id: &str) -> Option<Self> {
        match plugin_id {
            "dev.floatdaw.self-eq" => Some(Self::Eq),
            "dev.floatdaw.self-comp" => Some(Self::Compressor),
            _ => None,
        }
    }

    fn parameter_id(self, parameter: &str) -> Option<u32> {
        match (self, parameter) {
            (Self::Eq, "low_gain_db") => Some(0),
            (Self::Eq, "mid_gain_db") => Some(1),
            (Self::Eq, "mid_frequency_hz") => Some(2),
            (Self::Eq, "high_gain_db") => Some(3),
            (Self::Compressor, "threshold_db") => Some(0),
            (Self::Compressor, "ratio") => Some(1),
            (Self::Compressor, "attack_ms") => Some(2),
            (Self::Compressor, "release_ms") => Some(3),
            (Self::Compressor, "makeup_gain_db") => Some(4),
            _ => None,
        }
    }
}

struct CompiledAutomation {
    processor: usize,
    parameter: String,
    values: CompiledAutomationValues,
}

impl CompiledAutomation {
    fn matches_rt_parameter(&self, parameter: crate::event::RtPluginParameter) -> bool {
        use crate::event::RtPluginParameter;
        match parameter {
            RtPluginParameter::Vst3ParamId(id) => {
                self.parameter
                    .strip_prefix("vst3:")
                    .unwrap_or(&self.parameter)
                    .parse::<u32>()
                    .ok()
                    == Some(id)
            }
            RtPluginParameter::AuParamId(id) => {
                self.parameter
                    .strip_prefix("au:")
                    .unwrap_or(&self.parameter)
                    .parse::<u32>()
                    .ok()
                    == Some(id)
            }
            RtPluginParameter::ClapParamId(id) => self.parameter.parse::<u32>().ok() == Some(id),
            _ => false,
        }
    }

    fn apply_write(&self, write: AutomationWrite, value: f64) {
        self.values.apply_write(write, value);
    }

    fn rendered_value(&self, sample: u64) -> Option<f64> {
        self.values.rendered_value(sample)
    }
}

struct CompiledAutomationValues {
    points: Vec<CompiledAutomationPoint>,
    write_state: AtomicU8,
    manual_value: AtomicU64,
}

impl CompiledAutomationValues {
    fn new(points: Vec<CompiledAutomationPoint>) -> Self {
        Self {
            points,
            write_state: AtomicU8::new(0),
            manual_value: AtomicU64::new(0.0_f64.to_bits()),
        }
    }

    fn value_at(&self, sample: u64) -> Option<f64> {
        let first = self.points.first()?;
        if sample <= first.sample {
            return Some(first.value);
        }
        let index = self.points.partition_point(|point| point.sample <= sample);
        let Some(right) = self.points.get(index) else {
            return self.points.last().map(|point| point.value);
        };
        let left = self.points[index - 1];
        let span = right.sample.saturating_sub(left.sample);
        if span == 0 {
            return Some(right.value);
        }
        let position = sample.saturating_sub(left.sample);
        let amount = position as f64 / span as f64;
        let shaped = match left.curve {
            CurveShape::Linear => amount,
            CurveShape::Hold => return Some(left.value),
            CurveShape::Bezier { tension } => cubic_ease(amount, tension),
        };
        Some(left.value + (right.value - left.value) * shaped)
    }

    fn apply_write(&self, write: AutomationWrite, value: f64) {
        match write {
            AutomationWrite::Touch => {
                self.manual_value.store(value.to_bits(), Ordering::Release);
                self.write_state.store(1, Ordering::Release);
            }
            AutomationWrite::TouchEnd | AutomationWrite::Resume => {
                self.write_state.store(0, Ordering::Release);
            }
            AutomationWrite::Latch | AutomationWrite::LatchEnd => {
                if write == AutomationWrite::Latch {
                    self.manual_value.store(value.to_bits(), Ordering::Release);
                }
                self.write_state.store(2, Ordering::Release);
            }
            AutomationWrite::Suspend => {
                self.manual_value.store(value.to_bits(), Ordering::Release);
                self.write_state.store(3, Ordering::Release);
            }
            AutomationWrite::Commit => {}
        }
    }

    fn rendered_value(&self, sample: u64) -> Option<f64> {
        match self.write_state.load(Ordering::Acquire) {
            0 => self.value_at(sample),
            1..=3 => Some(f64::from_bits(self.manual_value.load(Ordering::Acquire))),
            _ => None,
        }
    }
}

#[derive(Clone, Copy)]
struct CompiledAutomationPoint {
    sample: u64,
    value: f64,
    curve: CurveShape,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CompiledTrackParamKind {
    Fader,
    Pan,
}

struct CompiledTrackParam {
    kind: CompiledTrackParamKind,
    values: CompiledAutomationValues,
}

fn cubic_ease(t: f64, tension: f64) -> f64 {
    let t = t.clamp(0.0, 1.0);
    let tension = if tension.is_finite() {
        tension.clamp(-1.0, 1.0)
    } else {
        0.0
    };
    let weight = tension.abs();
    let cubic = if tension >= 0.0 {
        t * t * t
    } else {
        let inverse = 1.0 - t;
        1.0 - inverse * inverse * inverse
    };
    t + (cubic - t) * weight
}

/// A track chain split into per-sample built-in runs and block-staged sandboxes.
///
/// Processors before the first sandbox keep running inside the per-sample source
/// render, exactly as on an unstaged track. Everything from the first sandbox on
/// runs once per block in declaration order, so a second foreign instance or a
/// built-in after a foreign one is processed rather than skipped.
struct StagedChain {
    /// Processor index of the first sandboxed plug-in.
    first_foreign: usize,
    segments: Vec<StageSegment>,
    plane_left: Vec<AtomicU32>,
    plane_right: Vec<AtomicU32>,
}

enum StageSegment {
    /// Built-in processors `start..end`, run per sample.
    BuiltIn { start: usize, end: usize },
    /// One sandboxed plug-in instance.
    Foreign(ForeignStage),
}

/// Pre-allocated bus buffers and latency FIFOs for one sandboxed instance.
struct ForeignStage {
    processor: usize,
    chain: Arc<SandboxGainChain>,
    /// Active input buses in descriptor order.
    inputs: Vec<float_plugin_sandbox::SandboxBusBuffer>,
    /// Active output buses in descriptor order, as returned by the sandbox.
    outputs: Vec<float_plugin_sandbox::SandboxBusBuffer>,
    /// Outputs after the fixed-latency FIFO, aligned with the current block.
    aligned: Vec<float_plugin_sandbox::SandboxBusBuffer>,
    fifos: Vec<[crate::bus_stage::LatencyFifo; 2]>,
    /// Main input of the previous call, used as a latency-aligned dry signal
    /// whenever the sandbox cannot supply that block.
    previous_left: Vec<AtomicU32>,
    previous_right: Vec<AtomicU32>,
    main_input: Option<usize>,
    main_output: Option<usize>,
}

/// Latency of a sandboxed processor in a graph handing it `block_frames` per call.
///
/// Sandboxes are prepared with the full transport capacity so a device buffer
/// change can re-publish the graph while keeping every live instance. Their
/// transport latency is the graph's latency FIFO, not the prepared capacity.
fn sandbox_latency(chain: &SandboxGainChain, block_frames: usize) -> u32 {
    chain
        .dynamic_latency_samples()
        .saturating_sub(chain.block_frames() as u32)
        .saturating_add(block_frames as u32)
}

/// Sum of non-bypassed processor latencies before processor index `end`.
fn chain_prefix_latency(track: &CompiledTrack, end: usize) -> u32 {
    track.processors[..end.min(track.processors.len())]
        .iter()
        .filter(|processor| !processor.is_bypassed())
        .map(CompiledProcessor::latency_samples)
        .sum()
}

fn build_staged_chain(
    processors: &[CompiledProcessor],
    block_frames: usize,
) -> Option<StagedChain> {
    let first_foreign = processors.iter().position(|processor| {
        matches!(processor.processor, CompiledProcessorKind::SandboxGain(_))
    })?;
    let mut segments = Vec::new();
    let mut builtin_start = None;
    for (index, processor) in processors.iter().enumerate().skip(first_foreign) {
        match &processor.processor {
            CompiledProcessorKind::SandboxGain(chain) => {
                if let Some(start) = builtin_start.take() {
                    segments.push(StageSegment::BuiltIn { start, end: index });
                }
                segments.push(StageSegment::Foreign(ForeignStage::new(
                    index,
                    Arc::clone(chain),
                    block_frames,
                )));
            }
            // Retained CLAP chains never share a track with sandboxes: a mixed
            // chain is compiled without its CLAP effects.
            CompiledProcessorKind::BuiltIn(_) | CompiledProcessorKind::Hosted { .. } => {
                builtin_start.get_or_insert(index);
            }
        }
    }
    if let Some(start) = builtin_start {
        segments.push(StageSegment::BuiltIn {
            start,
            end: processors.len(),
        });
    }
    Some(StagedChain {
        first_foreign,
        segments,
        plane_left: crate::bus_stage::atomic_channel(block_frames),
        plane_right: crate::bus_stage::atomic_channel(block_frames),
    })
}

impl ForeignStage {
    fn new(processor: usize, chain: Arc<SandboxGainChain>, block_frames: usize) -> Self {
        use float_plugin_sandbox::SandboxBusBuffer;
        let frames = block_frames.max(chain.block_frames());
        let delay = block_frames;
        let active_inputs = chain
            .input_bus_descriptors()
            .iter()
            .filter(|bus| bus.active)
            .collect::<Vec<_>>();
        let active_outputs = chain
            .output_bus_descriptors()
            .iter()
            .filter(|bus| bus.active)
            .collect::<Vec<_>>();
        let buffers = |buses: &[&float_plugin_sandbox::SandboxBusDescriptor]| {
            buses
                .iter()
                .map(|bus| SandboxBusBuffer::new(bus.index, bus.channels, frames))
                .collect::<Vec<_>>()
        };
        Self {
            processor,
            inputs: buffers(&active_inputs),
            outputs: buffers(&active_outputs),
            aligned: buffers(&active_outputs),
            fifos: active_outputs
                .iter()
                .map(|_| {
                    [
                        crate::bus_stage::LatencyFifo::new(delay),
                        crate::bus_stage::LatencyFifo::new(delay),
                    ]
                })
                .collect(),
            previous_left: crate::bus_stage::atomic_channel(frames),
            previous_right: crate::bus_stage::atomic_channel(frames),
            main_input: active_inputs
                .iter()
                .position(|bus| bus.role == SandboxBusRole::Main),
            main_output: active_outputs
                .iter()
                .position(|bus| bus.role == SandboxBusRole::Main),
            chain,
        }
    }
}

/// Undelayed frames of a route source track and the delays that align its output.
struct RouteTap {
    pre_fader: Vec<AtomicStereoSample>,
    post_fader: Vec<AtomicStereoSample>,
    pre_delay: crate::bus_stage::RouteDelay,
    post_delay: crate::bus_stage::RouteDelay,
}

impl RouteTap {
    fn new() -> Self {
        let frames = || {
            (0..MAX_HOSTED_BLOCK_FRAMES)
                .map(|_| AtomicStereoSample::default())
                .collect()
        };
        let max = crate::bus_stage::RouteDelay::MAX_DELAY_FRAMES;
        Self {
            pre_fader: frames(),
            post_fader: frames(),
            pre_delay: crate::bus_stage::RouteDelay::new(max),
            post_delay: crate::bus_stage::RouteDelay::new(max),
        }
    }
}

/// Where a plug-in bus route reads its signal.
#[derive(Clone, Copy)]
enum RouteSource {
    /// The source track's pre- or post-fader output.
    TrackOutput { pre_fader: bool },
    /// One aligned output bus of a staged sandbox.
    Stage {
        segment: usize,
        output: usize,
        processor: usize,
    },
}

/// Where a plug-in bus route delivers its signal.
#[derive(Clone, Copy)]
enum RouteDestination {
    /// The destination bus track's own input.
    TrackInput,
    /// One input bus of a staged sandbox.
    Stage {
        segment: usize,
        input: usize,
        processor: usize,
    },
}

/// A send with at least one plug-in bus endpoint, resolved to buffer positions.
struct CompiledPortRoute {
    source_track: usize,
    source: RouteSource,
    destination_track: usize,
    destination: RouteDestination,
    gain: f32,
    enabled: bool,
    channel_mode: PluginBusChannelMode,
    delay: crate::bus_stage::RouteDelay,
    /// Set when the destination precedes the source in time and cannot be aligned.
    uncompensated: AtomicBool,
    /// Instance named by the warning emitted for this route.
    warning_instance: InstanceId,
}

/// Resolves sends with plug-in bus endpoints against the compiled stages.
///
/// A route whose instance was not instantiated, is not a sandboxed plug-in, or
/// names an inactive or absent bus is dropped with `plugin_bus_route_unavailable`
/// instead of failing the graph, so a degraded project keeps playing.
fn compile_port_routes(
    project: &Project,
    tracks: &[CompiledTrack],
    warnings: &mut Vec<GraphCompileWarning>,
) -> Vec<CompiledPortRoute> {
    let mut routes = Vec::new();
    for send in project
        .mixer()
        .sends()
        .iter()
        .filter(|send| send.source_output.is_some() || send.destination_input.is_some())
    {
        let warning_instance = send
            .source_output
            .as_ref()
            .or(send.destination_input.as_ref())
            .map(|port| port.instance)
            .expect("filtered to routes with a plug-in endpoint");
        let (Some(source_track), Some(destination_track)) = (
            tracks.iter().position(|track| track.id == send.source),
            tracks.iter().position(|track| track.id == send.destination),
        ) else {
            continue;
        };
        let routable_source = matches!(
            tracks[source_track].kind,
            TrackKind::Audio | TrackKind::Midi | TrackKind::Bus
        );
        let routable_destination = match send.destination_input {
            Some(_) => matches!(
                tracks[destination_track].kind,
                TrackKind::Audio | TrackKind::Midi | TrackKind::Bus
            ),
            None => tracks[destination_track].kind == TrackKind::Bus,
        };
        let source = match &send.source_output {
            None => Some((
                RouteSource::TrackOutput {
                    pre_fader: send.pre_fader,
                },
                2,
            )),
            Some(port) => find_stage_bus(&tracks[source_track], port, false).map(
                |(segment, output, processor, channels)| {
                    (
                        RouteSource::Stage {
                            segment,
                            output,
                            processor,
                        },
                        channels,
                    )
                },
            ),
        };
        let destination = match &send.destination_input {
            None => Some((RouteDestination::TrackInput, 2)),
            Some(port) => find_stage_bus(&tracks[destination_track], port, true).map(
                |(segment, input, processor, channels)| {
                    (
                        RouteDestination::Stage {
                            segment,
                            input,
                            processor,
                        },
                        channels,
                    )
                },
            ),
        };
        let (
            true,
            true,
            Some((source, source_channels)),
            Some((destination, destination_channels)),
        ) = (routable_source, routable_destination, source, destination)
        else {
            warnings.push(GraphCompileWarning {
                code: "plugin_bus_route_unavailable",
                instance_id: warning_instance,
            });
            continue;
        };
        let Ok(channel_mode) = channel_mode_for(source_channels, destination_channels) else {
            warnings.push(GraphCompileWarning {
                code: "plugin_bus_route_unavailable",
                instance_id: warning_instance,
            });
            continue;
        };
        routes.push(CompiledPortRoute {
            source_track,
            source,
            destination_track,
            destination,
            gain: db_to_gain(send.gain.get()),
            enabled: send.enabled,
            channel_mode,
            delay: crate::bus_stage::RouteDelay::new(
                crate::bus_stage::RouteDelay::MAX_DELAY_FRAMES,
            ),
            uncompensated: AtomicBool::new(false),
            warning_instance,
        });
    }
    routes
}

/// Finds `(segment, bus position, processor, channels)` for an active stage bus.
fn find_stage_bus(
    track: &CompiledTrack,
    port: &PluginBusPort,
    input: bool,
) -> Option<(usize, usize, usize, u32)> {
    let staged = track.staged.as_ref()?;
    staged
        .segments
        .iter()
        .enumerate()
        .find_map(|(segment, stage)| {
            let StageSegment::Foreign(stage) = stage else {
                return None;
            };
            if track.processors[stage.processor].instance_id != port.instance {
                return None;
            }
            let buses = if input { &stage.inputs } else { &stage.aligned };
            buses
                .iter()
                .position(|bus| bus.index() == port.bus)
                .map(|position| {
                    (
                        segment,
                        position,
                        stage.processor,
                        buses[position].channels(),
                    )
                })
        })
}

struct CompiledSend {
    source: usize,
    destination: usize,
    gain: f32,
    enabled: bool,
    pre_fader: bool,
}

#[derive(Default)]
struct AtomicStereoSample {
    left: AtomicU32,
    right: AtomicU32,
}

impl AtomicStereoSample {
    fn store(&self, left: f32, right: f32) {
        // This scratch is written and consumed by one render invocation. Atomics make the
        // shared compiled graph `Sync`; cross-thread worker publication uses a separate buffer.
        self.left.store(left.to_bits(), Ordering::Relaxed);
        self.right.store(right.to_bits(), Ordering::Relaxed);
    }

    fn load(&self) -> (f32, f32) {
        (
            f32::from_bits(self.left.load(Ordering::Relaxed)),
            f32::from_bits(self.right.load(Ordering::Relaxed)),
        )
    }
}

struct CompiledClip {
    id: float_core::ClipId,
    timeline_start: i64,
    timeline_len: usize,
    source_start: usize,
    source_len: usize,
    buffer: MediaBuffer,
    cursor: Option<MediaCursor>,
    precompiled: Option<Arc<Vec<f32>>>,
    channels: u16,
    gain_bits: AtomicU32,
    fade_in: Option<CompiledFade>,
    fade_out: Option<CompiledFade>,
    muted: std::sync::atomic::AtomicBool,
    reversed: std::sync::atomic::AtomicBool,
    looped: bool,
}

struct CompiledMidiNote {
    clip_id: float_core::ClipId,
    start_sample: i64,
    end_sample: i64,
    key: u8,
    velocity: u8,
    channel: u8,
    frequency_hz: f64,
    muted: std::sync::atomic::AtomicBool,
}

struct CompiledMidiEvent {
    clip_id: float_core::ClipId,
    sample: i64,
    kind: MidiEventKind,
    channel: u8,
    muted: AtomicBool,
}

fn equal_sample_range_by<T>(
    sorted: &[T],
    sample: i64,
    mut sample_of: impl FnMut(&T) -> i64,
) -> std::ops::Range<usize> {
    let first = sorted.partition_point(|item| sample_of(item) < sample);
    let end = first + sorted[first..].partition_point(|item| sample_of(item) == sample);
    first..end
}

#[cfg(test)]
mod midi_event_index_tests {
    use super::{CompiledMidiEvent, CompiledMidiNote, equal_sample_range_by};
    use float_core::MidiEventKind;
    use std::sync::atomic::AtomicBool;

    fn note(start_sample: i64, end_sample: i64, key: u8) -> CompiledMidiNote {
        CompiledMidiNote {
            clip_id: float_core::ClipId::from_uuid(uuid::Uuid::nil()),
            start_sample,
            end_sample,
            key,
            velocity: 100,
            channel: 0,
            frequency_hz: 440.0,
            muted: AtomicBool::new(false),
        }
    }

    #[test]
    fn note_and_controller_event_ranges_keep_all_same_sample_events() {
        let notes = vec![
            note(2, 4, 60),
            note(5, 9, 62),
            note(5, 8, 64),
            note(6, 9, 67),
            note(10, 11, 65),
        ];
        let starts = equal_sample_range_by(&notes, 5, |note| note.start_sample);
        assert_eq!(
            notes[starts]
                .iter()
                .map(|note| note.key)
                .collect::<Vec<_>>(),
            [62, 64]
        );

        let mut end_indices = (0..notes.len()).collect::<Vec<_>>();
        end_indices.sort_by_key(|&index| (notes[index].end_sample, index));
        let ends = equal_sample_range_by(&end_indices, 9, |&index| notes[index].end_sample);
        assert_eq!(
            end_indices[ends]
                .iter()
                .map(|&index| notes[index].key)
                .collect::<Vec<_>>(),
            [62, 67]
        );

        let events = vec![
            CompiledMidiEvent {
                clip_id: float_core::ClipId::from_uuid(uuid::Uuid::nil()),
                sample: 5,
                kind: MidiEventKind::PitchBend { value: 9_000 },
                channel: 0,
                muted: AtomicBool::new(false),
            },
            CompiledMidiEvent {
                clip_id: float_core::ClipId::from_uuid(uuid::Uuid::nil()),
                sample: 5,
                kind: MidiEventKind::ControlChange {
                    controller: 1,
                    value: 64,
                },
                channel: 0,
                muted: AtomicBool::new(true),
            },
            CompiledMidiEvent {
                clip_id: float_core::ClipId::from_uuid(uuid::Uuid::nil()),
                sample: 7,
                kind: MidiEventKind::ChannelPressure { value: 90 },
                channel: 0,
                muted: AtomicBool::new(false),
            },
        ];
        let same_sample = equal_sample_range_by(&events, 5, |event| event.sample);
        assert_eq!(same_sample.len(), 2);
        assert!(events[same_sample.start].event_at(5));
        assert!(!events[same_sample.start + 1].event_at(5));
    }

    #[test]
    fn event_sample_lookup_uses_binary_search_comparisons() {
        use std::cell::Cell;

        let samples = (0..100_000_i64).collect::<Vec<_>>();
        let comparisons = Cell::new(0);
        let range = equal_sample_range_by(&samples, 99_999, |sample| {
            comparisons.set(comparisons.get() + 1);
            *sample
        });
        assert_eq!(range, 99_999..100_000);
        assert!(comparisons.get() <= 40, "{} comparisons", comparisons.get());
    }
}

impl CompiledMidiEvent {
    fn event_at(&self, timeline_sample: i64) -> bool {
        !self.muted.load(Ordering::Acquire) && self.sample == timeline_sample
    }
}

impl Clone for CompiledMidiNote {
    fn clone(&self) -> Self {
        Self {
            clip_id: self.clip_id,
            start_sample: self.start_sample,
            end_sample: self.end_sample,
            key: self.key,
            velocity: self.velocity,
            channel: self.channel,
            frequency_hz: self.frequency_hz,
            muted: std::sync::atomic::AtomicBool::new(self.muted.load(Ordering::Acquire)),
        }
    }
}

impl CompiledMidiNote {
    fn active_at(&self, timeline_sample: i64) -> bool {
        !self.muted.load(Ordering::Acquire)
            && self.start_sample < timeline_sample
            && timeline_sample < self.end_sample
    }

    fn render_sample(
        &self,
        timeline_sample: i64,
        sample_rate: u32,
        left: &mut f32,
        right: &mut f32,
    ) {
        if self.muted.load(Ordering::Acquire) {
            return;
        }
        if timeline_sample < self.start_sample || timeline_sample >= self.end_sample {
            return;
        }
        let relative = timeline_sample.saturating_sub(self.start_sample);
        let duration = self.end_sample.saturating_sub(self.start_sample).max(1);
        let frequency = self.frequency_hz;
        let phase = std::f64::consts::TAU * frequency * (relative as f64 / f64::from(sample_rate));
        let attack = (relative as f32 / 64.0).clamp(0.0, 1.0);
        let release = ((duration - relative) as f32 / 64.0).clamp(0.0, 1.0);
        let envelope = attack.min(release);
        let amplitude = (f32::from(self.velocity) / 127.0) * MIDI_SYNTH_GAIN * envelope;
        let sample = (phase.sin() as f32) * amplitude;
        *left += sample;
        *right += sample;
    }
}

impl CompiledClip {
    fn render_sample(&self, timeline_sample: i64, offline: bool, left: &mut f32, right: &mut f32) {
        if self.muted.load(Ordering::Acquire) {
            return;
        }
        let relative = timeline_sample.saturating_sub(self.timeline_start);
        let Ok(relative) = usize::try_from(relative) else {
            return;
        };
        if relative >= self.timeline_len || self.source_len == 0 {
            return;
        }
        let mut source_relative = if self.looped {
            relative % self.source_len
        } else {
            if relative >= self.source_len {
                return;
            }
            relative
        };
        if self.reversed.load(Ordering::Acquire) {
            source_relative = self
                .source_len
                .saturating_sub(1)
                .saturating_sub(source_relative);
        }
        let Some(source_frame) = self.source_start.checked_add(source_relative) else {
            return;
        };
        let channels = usize::from(self.channels);
        let (source_left, source_right) = if let Some(precompiled) = &self.precompiled {
            let source_left = precompiled[source_frame * channels];
            let source_right = if channels == 1 {
                source_left
            } else {
                precompiled[source_frame * channels + 1]
            };
            (source_left, source_right)
        } else if offline {
            // Offline rendering is not paced by the audio callback. Read from the complete
            // mapped proxy so a distant render range cannot outrun its asynchronous RT ring.
            let samples = self.buffer.samples();
            let sample_index = source_frame.saturating_mul(channels);
            let source_left = samples.get(sample_index).copied().unwrap_or(0.0);
            let source_right = if channels == 1 {
                source_left
            } else {
                samples
                    .get(sample_index.saturating_add(1))
                    .copied()
                    .unwrap_or(0.0)
            };
            (source_left, source_right)
        } else {
            let sample = |channel| {
                self.cursor.as_ref().map_or_else(
                    || self.buffer.sample_at(source_frame, channel),
                    |cursor| cursor.sample_at(source_frame, channel),
                )
            };
            let source_left = sample(0);
            let source_right = if channels == 1 {
                source_left
            } else {
                sample(1)
            };
            (source_left, source_right)
        };
        let fade = self.fade_gain(relative);
        let gain = f32::from_bits(self.gain_bits.load(Ordering::Acquire)) * fade;
        *left += apply_gain(source_left, gain);
        *right += apply_gain(source_right, gain);
    }

    fn fade_gain(&self, relative: usize) -> f32 {
        let mut gain = 1.0;
        if let Some(fade) = self.fade_in
            && fade.samples > 0
            && relative < fade.samples
        {
            gain *= fade.value(fade.edge_progress(relative));
        }
        if let Some(fade) = self.fade_out
            && fade.samples > 0
        {
            let remaining = self.timeline_len.saturating_sub(relative);
            if remaining <= fade.samples {
                gain *= fade.value(fade.edge_progress(remaining.saturating_sub(1)));
            }
        }
        gain
    }
}

#[derive(Clone, Copy)]
struct CompiledFade {
    samples: usize,
    curve: FadeCurve,
}

impl CompiledFade {
    fn edge_progress(self, edge_index: usize) -> f32 {
        if self.samples <= 1 {
            1.0
        } else {
            edge_index as f32 / self.samples.saturating_sub(1) as f32
        }
    }

    fn value(self, progress: f32) -> f32 {
        match self.curve {
            FadeCurve::Linear => progress,
            FadeCurve::EqualPower => (progress * std::f32::consts::FRAC_PI_2).sin(),
        }
    }
}

pub(crate) fn resolve_extent_samples(
    placement: ClipPlacement,
    extent: ClipExtent,
    tempo_map: &float_core::TempoMap,
) -> Result<usize, GraphCompileError> {
    match extent {
        ClipExtent::Samples { len } => {
            usize::try_from(len).map_err(|_| GraphCompileError::InvalidTimelineRange)
        }
        ClipExtent::Musical { len } => {
            let start_beat = match placement {
                ClipPlacement::Musical { start } => start,
                ClipPlacement::Absolute { start } => tempo_map.sample_to_beat(start),
            };
            let end_tick = start_beat
                .get()
                .checked_add(len.get())
                .and_then(|value| BeatTick::new(value).ok())
                .ok_or(GraphCompileError::InvalidTimelineRange)?;
            let start_sample = placement.resolve_to_sample(tempo_map).get();
            let end_sample = tempo_map.beat_to_sample(end_tick).get();
            usize::try_from(end_sample.saturating_sub(start_sample))
                .map_err(|_| GraphCompileError::InvalidTimelineRange)
        }
    }
}

fn compile_midi_notes(
    clip_id: float_core::ClipId,
    placement: ClipPlacement,
    midi: &float_core::MidiClipContent,
    muted: bool,
    tempo_map: &float_core::TempoMap,
    out: &mut Vec<CompiledMidiNote>,
) -> Result<(), GraphCompileError> {
    let clip_start_tick = match placement {
        ClipPlacement::Musical { start } => start,
        ClipPlacement::Absolute { start } => tempo_map.sample_to_beat(start),
    };
    for note in &midi.notes {
        if note.velocity == 0 || note.len == BeatTick::ZERO {
            continue;
        }
        let relative_start = note
            .start
            .get()
            .checked_sub(midi.local_start.get())
            .ok_or(GraphCompileError::InvalidTimelineRange)?;
        let start_tick = clip_start_tick
            .checked_add(relative_start)
            .map_err(|_| GraphCompileError::InvalidTimelineRange)?;
        let end_tick = start_tick
            .checked_add(note.len.get())
            .map_err(|_| GraphCompileError::InvalidTimelineRange)?;
        let start_sample = tempo_map.beat_to_sample(start_tick).get();
        let end_sample = tempo_map.beat_to_sample(end_tick).get();
        if end_sample > start_sample {
            out.push(CompiledMidiNote {
                clip_id,
                start_sample,
                end_sample,
                key: note.key,
                velocity: note.velocity,
                channel: note.channel.min(15),
                frequency_hz: 440.0_f64 * 2.0_f64.powf((f64::from(note.key) - 69.0) / 12.0),
                muted: std::sync::atomic::AtomicBool::new(muted),
            });
        }
    }
    out.sort_by_key(|note| (note.start_sample, note.key, note.end_sample));
    Ok(())
}

fn compile_midi_events(
    clip_id: float_core::ClipId,
    placement: ClipPlacement,
    midi: &float_core::MidiClipContent,
    muted: bool,
    tempo_map: &float_core::TempoMap,
    out: &mut Vec<CompiledMidiEvent>,
) -> Result<(), GraphCompileError> {
    let clip_start_tick = match placement {
        ClipPlacement::Musical { start } => start,
        ClipPlacement::Absolute { start } => tempo_map.sample_to_beat(start),
    };
    for event in &midi.events {
        let relative = event
            .at
            .get()
            .checked_sub(midi.local_start.get())
            .ok_or(GraphCompileError::InvalidTimelineRange)?;
        let tick = clip_start_tick
            .checked_add(relative)
            .map_err(|_| GraphCompileError::InvalidTimelineRange)?;
        out.push(CompiledMidiEvent {
            clip_id,
            sample: tempo_map.beat_to_sample(tick).get(),
            kind: event.kind,
            channel: event.channel.min(15),
            muted: AtomicBool::new(muted),
        });
    }
    out.sort_by_key(|event| event.sample);
    Ok(())
}

fn resolve_fade_samples(
    fade: Option<Fade>,
    placement: ClipPlacement,
    tempo_map: &float_core::TempoMap,
) -> Result<Option<CompiledFade>, GraphCompileError> {
    fade.map(|fade| {
        let samples = match fade.len {
            DurationValue::Samples(samples) => {
                usize::try_from(samples).map_err(|_| GraphCompileError::InvalidTimelineRange)?
            }
            DurationValue::Musical(len) => {
                resolve_extent_samples(placement, ClipExtent::Musical { len }, tempo_map)?
            }
        };
        Ok(CompiledFade {
            samples,
            curve: fade.curve,
        })
    })
    .transpose()
}

fn db_to_gain(db: f64) -> f32 {
    if db == 0.0 {
        1.0
    } else {
        10.0_f64.powf(db / 20.0) as f32
    }
}

fn apply_gain(sample: f32, gain: f32) -> f32 {
    if gain == 1.0 { sample } else { sample * gain }
}

fn self_clap_binary_path() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("FLOAT_SELF_CLAP_PATH").map(PathBuf::from)
        && path.is_file()
    {
        return Some(path);
    }
    let file_name = format!(
        "{}float_self_clap{}",
        std::env::consts::DLL_PREFIX,
        std::env::consts::DLL_SUFFIX
    );
    let executable_sibling = std::env::current_exe().ok().map(|mut path| {
        while path
            .file_name()
            .is_some_and(|name| name != "debug" && name != "release")
        {
            path.pop();
        }
        path.join(&file_name)
    });
    [
        executable_sibling,
        Some(PathBuf::from("dist/FloatDSP.clap")),
        Some(PathBuf::from("target/debug").join(&file_name)),
        Some(PathBuf::from("target/release").join(&file_name)),
    ]
    .into_iter()
    .flatten()
    .find(|path| path.is_file())
}

#[cfg(test)]
mod automation_tests {
    use super::*;

    #[test]
    fn transport_meter_position_respects_eighth_and_quarter_note_denominators() {
        let six_eighths = TimeSignature::new(6, 8).unwrap();
        let seven_quarters = TimeSignature::new(7, 4).unwrap();
        let map = MeterMap::new(vec![
            float_core::MeterSegment::new(BeatTick::ZERO, six_eighths).unwrap(),
            float_core::MeterSegment::new(
                BeatTick::new(6 * TICKS_PER_QUARTER).unwrap(),
                seven_quarters,
            )
            .unwrap(),
        ])
        .unwrap();

        let (signature, bar) =
            meter_position(&map, BeatTick::new(5 * TICKS_PER_QUARTER / 2).unwrap());
        assert_eq!(signature, six_eighths);
        assert_eq!(bar, 0);

        let (signature, bar) = meter_position(&map, BeatTick::new(12 * TICKS_PER_QUARTER).unwrap());
        assert_eq!(signature, seven_quarters);
        assert_eq!(bar, 6 * TICKS_PER_QUARTER);

        let (signature, bar) = meter_position(&map, BeatTick::new(14 * TICKS_PER_QUARTER).unwrap());
        assert_eq!(signature, seven_quarters);
        assert_eq!(bar, 13 * TICKS_PER_QUARTER);
    }

    fn values(curve: CurveShape) -> CompiledAutomationValues {
        CompiledAutomationValues::new(vec![
            CompiledAutomationPoint {
                sample: 0,
                value: 0.0,
                curve,
            },
            CompiledAutomationPoint {
                sample: 10,
                value: 1.0,
                curve: CurveShape::Linear,
            },
        ])
    }

    #[test]
    fn unchanged_foreign_processor_survives_graph_retirement_and_failed_preview() {
        use float_core::{
            EffectInstance, MixerState, PluginBackendKind, PluginId, ProjectId, ProjectMeta,
            TimeSignature, Track, TrackMixState,
        };
        let instance = InstanceId::from_uuid(uuid::Uuid::new_v4());
        let effect = EffectInstance::new(
            instance,
            PluginId {
                backend: PluginBackendKind::Vst3,
                id: "dev.floatdaw.sandbox-gain-test".into(),
            },
            "foreign",
            0,
        );
        let track = Track::from_parts(
            TrackId::from_uuid(uuid::Uuid::new_v4()),
            TrackKind::Audio,
            "Foreign",
            Vec::new(),
            vec![effect],
            Vec::new(),
            TrackMixState::default(),
        );
        let project = Project::new(
            ProjectMeta::new(
                1,
                ProjectId::from_uuid(uuid::Uuid::new_v4()),
                48_000,
                TempoMap::constant(48_000, 120.0).unwrap(),
                TimeSignature::new(4, 4).unwrap(),
            )
            .unwrap(),
            vec![track],
            MixerState::default(),
            Vec::new(),
        )
        .unwrap();
        let compiler = GraphCompiler::new().with_disabled_backends(DisabledPluginBackends::NONE);
        let first = compiler
            .compile(&project, &PlaybackMedia::new(), 0)
            .unwrap();
        let old = first.native_plugin_editor(instance).unwrap();
        let pool = first.builtin_processor_pool(&project).without_builtins();
        let second = compiler
            .compile_reusing(&project, &PlaybackMedia::new(), 1, &pool)
            .unwrap();
        let retained = second.native_plugin_editor(instance).unwrap();
        assert!(old.same_processor(&retained));
        drop(pool);
        drop(first);
        assert_eq!(second.plugin_health()[0].health, PluginHealth::Available);
        let preview = compiler
            .compile(&project, &PlaybackMedia::new(), 2)
            .unwrap();
        assert!(!retained.same_processor(&preview.native_plugin_editor(instance).unwrap()));
        drop(preview);
        assert_eq!(second.plugin_health()[0].health, PluginHealth::Available);
    }

    #[test]
    fn foreign_processor_reuse_is_independent_of_mutable_effect_parameters() {
        use float_core::{
            AutomationLane, AutomationLaneId, AutomationTarget, AutomationTimebase, EffectInstance,
            MixerState, PluginBackendKind, PluginId, ProjectId, ProjectMeta, TimeSignature, Track,
            TrackKind, TrackMixState,
        };
        let instance = InstanceId::from_uuid(uuid::Uuid::from_u128(0x991));
        let track_id = TrackId::from_uuid(uuid::Uuid::from_u128(0x992));
        let mut effect = EffectInstance::new(
            instance,
            PluginId {
                backend: PluginBackendKind::Vst3,
                id: "dev.floatdaw.sandbox-gain-test".into(),
            },
            "foreign",
            0,
        );
        effect.set_param("gain".into(), 0.25);
        let track = Track::from_parts(
            track_id,
            TrackKind::Audio,
            "Foreign",
            Vec::new(),
            vec![effect.clone()],
            Vec::new(),
            TrackMixState::default(),
        );
        let sample_rate = 48_000;
        let meta = ProjectMeta::new(
            1,
            ProjectId::from_uuid(uuid::Uuid::from_u128(0x993)),
            sample_rate,
            TempoMap::constant(sample_rate, 120.0).unwrap(),
            TimeSignature::new(4, 4).unwrap(),
        )
        .unwrap();
        let project =
            Project::new(meta.clone(), vec![track], MixerState::default(), Vec::new()).unwrap();
        effect.set_param("gain".into(), 0.5);
        let changed_track = Track::from_parts(
            track_id,
            TrackKind::Audio,
            "Foreign",
            Vec::new(),
            vec![effect],
            vec![AutomationLane::new(
                AutomationLaneId::from_uuid(uuid::Uuid::from_u128(0x994)),
                AutomationTarget::Plugin {
                    instance_id: instance,
                    stable_slot_id: "foreign".into(),
                    plugin_id: PluginId {
                        backend: PluginBackendKind::Vst3,
                        id: "dev.floatdaw.sandbox-gain-test".into(),
                    },
                    param_id: "gain".into(),
                },
                AutomationTimebase::Musical,
            )],
            TrackMixState::default(),
        );
        let changed_project =
            Project::new(meta, vec![changed_track], MixerState::default(), Vec::new()).unwrap();

        let compiler = GraphCompiler::new().with_disabled_backends(DisabledPluginBackends::NONE);
        let first = compiler
            .compile(&project, &PlaybackMedia::new(), 0)
            .unwrap();
        let original = first.native_plugin_editor(instance).unwrap();
        let pool = first.builtin_processor_pool(&project).without_builtins();
        let strict_compile = compiler
            .compile_reusing(&changed_project, &PlaybackMedia::new(), 1, &pool)
            .unwrap();
        assert!(!original.same_processor(&strict_compile.native_plugin_editor(instance).unwrap()));
        drop(strict_compile);
        let second = compiler
            .compile_reusing(
                &changed_project,
                &PlaybackMedia::new(),
                2,
                &pool.with_foreign_mutable_updates(),
            )
            .unwrap();

        assert!(original.same_processor(&second.native_plugin_editor(instance).unwrap()));
    }

    #[test]
    fn automation_value_at_applies_linear_hold_and_bezier_shapes() {
        let linear = values(CurveShape::Linear);
        assert_eq!(linear.value_at(0), Some(0.0));
        assert_eq!(linear.value_at(5), Some(0.5));
        assert_eq!(linear.value_at(10), Some(1.0));

        let hold = values(CurveShape::Hold);
        assert_eq!(hold.value_at(9), Some(0.0));
        assert_eq!(hold.value_at(10), Some(1.0));

        let ease_in = values(CurveShape::Bezier { tension: 1.0 });
        let ease_out = values(CurveShape::Bezier { tension: -1.0 });
        assert!(ease_in.value_at(5).unwrap() < 0.5);
        assert!(ease_out.value_at(5).unwrap() > 0.5);
    }

    #[test]
    fn cubic_ease_is_finite_monotonic_and_preserves_endpoints() {
        for tension in [-1.0, -0.5, 0.0, 0.5, 1.0, f64::NAN] {
            assert_eq!(cubic_ease(0.0, tension), 0.0);
            assert_eq!(cubic_ease(1.0, tension), 1.0);
            let mut previous = 0.0;
            for step in 1..=100 {
                let value = cubic_ease(f64::from(step) / 100.0, tension);
                assert!(value.is_finite());
                assert!(value >= previous);
                previous = value;
            }
        }
    }

    fn compiled_event(sample: i64, kind: MidiEventKind) -> CompiledMidiEvent {
        CompiledMidiEvent {
            clip_id: float_core::ClipId::from_uuid(uuid::Uuid::nil()),
            sample,
            kind,
            channel: 0,
            muted: AtomicBool::new(false),
        }
    }

    #[test]
    fn controller_chase_replays_latest_pitch_bend_cc_and_pressure_at_discontinuities() {
        let events = vec![
            compiled_event(10, MidiEventKind::PitchBend { value: 9_000 }),
            compiled_event(
                20,
                MidiEventKind::ControlChange {
                    controller: 1,
                    value: 10,
                },
            ),
            compiled_event(
                30,
                MidiEventKind::ControlChange {
                    controller: 64,
                    value: 127,
                },
            ),
            compiled_event(40, MidiEventKind::ChannelPressure { value: 70 }),
            compiled_event(
                80,
                MidiEventKind::ControlChange {
                    controller: 1,
                    value: 100,
                },
            ),
            compiled_event(90, MidiEventKind::PitchBend { value: 12_000 }),
            compiled_event(
                100,
                MidiEventKind::ControlChange {
                    controller: 64,
                    value: 0,
                },
            ),
        ];
        let mut seek = Vec::new();
        for_each_controller_chase(&events, 100, |_, kind| seek.push(kind));
        assert_eq!(
            seek,
            vec![
                MidiEventKind::PitchBend { value: 8_192 },
                MidiEventKind::PitchBend { value: 12_000 },
                MidiEventKind::ChannelPressure { value: 0 },
                MidiEventKind::ChannelPressure { value: 70 },
                MidiEventKind::ControlChange {
                    controller: 1,
                    value: 0,
                },
                MidiEventKind::ControlChange {
                    controller: 1,
                    value: 100,
                },
                MidiEventKind::ControlChange {
                    controller: 64,
                    value: 0,
                },
                MidiEventKind::ControlChange {
                    controller: 64,
                    value: 127,
                },
            ]
        );

        let mut loop_wrap = Vec::new();
        for_each_controller_chase(&events, 25, |_, kind| loop_wrap.push(kind));
        assert_eq!(
            loop_wrap,
            vec![
                MidiEventKind::PitchBend { value: 8_192 },
                MidiEventKind::PitchBend { value: 9_000 },
                MidiEventKind::ChannelPressure { value: 0 },
                MidiEventKind::ControlChange {
                    controller: 1,
                    value: 0,
                },
                MidiEventKind::ControlChange {
                    controller: 1,
                    value: 10,
                },
                MidiEventKind::ControlChange {
                    controller: 64,
                    value: 0,
                },
            ]
        );
    }

    #[test]
    fn controller_chase_keeps_channel_state_and_program_change_independent() {
        let mut channel_one = compiled_event(12, MidiEventKind::ProgramChange { program: 7 });
        channel_one.channel = 1;
        let events = vec![channel_one];
        let mut chased = Vec::new();
        for_each_controller_chase(&events, 20, |channel, kind| chased.push((channel, kind)));
        assert!(chased.contains(&(1, MidiEventKind::ProgramChange { program: 7 })));
        assert!(chased.contains(&(0, MidiEventKind::PitchBend { value: 8_192 })));
        assert!(chased.contains(&(1, MidiEventKind::PitchBend { value: 8_192 })));
    }

    #[test]
    fn external_midi_encoding_uses_standard_pitch_bend_cc_and_pressure_messages() {
        assert_eq!(
            midi_event_bytes(MidiEventKind::PitchBend { value: 0x2345 }, 0),
            [0xE0, 0x45, 0x46]
        );
        assert_eq!(
            midi_event_bytes(
                MidiEventKind::ControlChange {
                    controller: 64,
                    value: 127,
                },
                0
            ),
            [0xB0, 64, 127]
        );
        assert_eq!(
            midi_event_bytes(MidiEventKind::ChannelPressure { value: 99 }, 0),
            [0xD0, 99, 0]
        );
        assert_eq!(
            midi_event_bytes(MidiEventKind::ProgramChange { program: 5 }, 9),
            [0xC9, 5, 0]
        );
        assert_eq!(
            midi_event_bytes(MidiEventKind::PitchBend { value: 8_192 }, 16),
            [0xEF, 0, 64]
        );
    }
}

#[cfg(test)]
mod stop_release_queue_tests {
    use super::*;
    use float_core::{
        EffectInstance, MixerState, PluginBackendKind, PluginId, ProjectId, ProjectMeta,
        TimeSignature, Track, TrackMixState,
    };

    fn external_midi_project(track_name: &str) -> Project {
        let sample_rate = 48_000;
        let instance = InstanceId::from_uuid(uuid::Uuid::from_u128(0x5_700));
        let effect = EffectInstance::new(
            instance,
            PluginId {
                backend: PluginBackendKind::Vst3,
                id: "dev.floatdaw.sandbox-gain-test".into(),
            },
            "midi-test",
            0,
        );
        let track = Track::from_parts(
            TrackId::from_uuid(uuid::Uuid::from_u128(0x5_701)),
            TrackKind::Midi,
            track_name,
            Vec::new(),
            vec![effect],
            Vec::new(),
            TrackMixState::default(),
        );
        Project::new(
            ProjectMeta::new(
                1,
                ProjectId::from_uuid(uuid::Uuid::from_u128(0x5_702)),
                sample_rate,
                TempoMap::constant(sample_rate, 120.0).unwrap(),
                TimeSignature::new(4, 4).unwrap(),
            )
            .unwrap(),
            vec![track],
            MixerState::default(),
            Vec::new(),
        )
        .unwrap()
    }

    fn external_midi_graph() -> CompiledGraph {
        let project = external_midi_project("MIDI test");
        GraphCompiler::new()
            .with_disabled_backends(DisabledPluginBackends::NONE)
            .compile(&project, &PlaybackMedia::new(), 1)
            .unwrap()
    }

    #[test]
    fn inline_capture_rejects_an_unsettled_editor_boundary() {
        let graph = external_midi_graph();
        let instance = InstanceId::from_uuid(uuid::Uuid::from_u128(0x5_700));
        let initial = graph.capture_external_plugin_states();
        assert!(initial.states.iter().any(|(id, _)| *id == instance));
        graph
            .native_plugin_editor(instance)
            .unwrap()
            .mark_capture_uncertain();
        let captured = graph.capture_external_plugin_states();
        assert!(captured.states.is_empty());
        assert_eq!(captured.failed_instances, vec![instance]);
    }

    #[test]
    fn transport_info_preserves_recording_flag_independently_of_playing() {
        let graph = external_midi_graph();
        let recording = graph.transport_info(
            128,
            TransportRenderContext {
                playing: false,
                recording: true,
                loop_enabled: true,
                loop_start: 0,
                loop_end: 48_000,
                timeline_epoch: 7,
            },
        );
        assert_eq!(recording.flags & TRANSPORT_FLAG_VALID, TRANSPORT_FLAG_VALID);
        assert_eq!(
            recording.flags & TRANSPORT_FLAG_RECORDING,
            TRANSPORT_FLAG_RECORDING
        );
        assert_eq!(recording.flags & TRANSPORT_FLAG_PLAYING, 0);
        assert_eq!(recording.cycle_start_music, 0.0);
        assert_eq!(recording.cycle_end_music, 2.0);
        assert_eq!(recording.timeline_epoch, 7);
        assert_eq!(
            recording.flags & TRANSPORT_FLAG_CYCLING,
            TRANSPORT_FLAG_CYCLING
        );

        let playing = graph.transport_info(
            256,
            TransportRenderContext {
                playing: true,
                recording: false,
                loop_enabled: false,
                loop_start: 0,
                loop_end: 0,
                timeline_epoch: 8,
            },
        );
        assert_eq!(playing.flags & TRANSPORT_FLAG_RECORDING, 0);
        assert_eq!(
            playing.flags & TRANSPORT_FLAG_PLAYING,
            TRANSPORT_FLAG_PLAYING
        );
        assert_eq!(playing.flags & TRANSPORT_FLAG_CYCLING, 0);
    }

    fn builtin_midi_project() -> Project {
        let sample_rate = 48_000;
        let effect = EffectInstance::new(
            InstanceId::from_uuid(uuid::Uuid::from_u128(0x5_703)),
            PluginId {
                backend: PluginBackendKind::BuiltIn,
                id: "float.synth".into(),
            },
            "builtin-midi-test",
            0,
        );
        let track = Track::from_parts(
            TrackId::from_uuid(uuid::Uuid::from_u128(0x5_704)),
            TrackKind::Midi,
            "MIDI test",
            Vec::new(),
            vec![effect],
            Vec::new(),
            TrackMixState::default(),
        );
        Project::new(
            ProjectMeta::new(
                1,
                ProjectId::from_uuid(uuid::Uuid::from_u128(0x5_705)),
                sample_rate,
                TempoMap::constant(sample_rate, 120.0).unwrap(),
                TimeSignature::new(4, 4).unwrap(),
            )
            .unwrap(),
            vec![track],
            MixerState::default(),
            Vec::new(),
        )
        .unwrap()
    }

    fn builtin_midi_graph() -> CompiledGraph {
        GraphCompiler::default()
            .compile(&builtin_midi_project(), &PlaybackMedia::new(), 1)
            .unwrap()
    }

    #[test]
    fn hosted_effects_reject_instrument_audition() {
        let mut graph = builtin_midi_graph();
        let processor = &mut graph.tracks[0].processors[0];
        let instance = processor.instance_id;
        processor.processor = CompiledProcessorKind::Hosted {
            chain_index: 0,
            kind: HostedProcessorKind::Eq,
        };
        assert!(!graph.can_trigger_instrument_note(instance));
        assert!(!graph.dispatch_instrument_note(instance, 60, 100));
        assert!(!graph.dispatch_instrument_note(instance, 60, 0));
    }

    #[test]
    fn full_external_midi_queue_retains_stop_releases_until_next_block() {
        let graph = external_midi_graph();
        let track = &graph.tracks[0];
        let processor = track
            .processors
            .iter()
            .position(|processor| {
                matches!(processor.processor, CompiledProcessorKind::SandboxGain(_))
            })
            .expect("fixture has a sandbox MIDI processor");
        let CompiledProcessorKind::SandboxGain(chain) = &track.processors[processor].processor
        else {
            unreachable!();
        };

        for channel in 0..16_u8 {
            track.record_timeline_sustain(processor, channel, true);
            track.record_timeline_note(processor, channel, 60, true);
            track.record_timeline_note(processor, channel, 60, true);
        }
        for index in 0..float_plugin_sandbox::MAX_BLOCK_PARAM_EVENTS {
            assert!(
                chain.push_midi_event(float_plugin_sandbox::SandboxMidiEvent {
                    sample_offset: 0,
                    data: [0xb0, 1, (index % 128) as u8],
                })
            );
        }
        assert!(
            !chain.push_midi_event(float_plugin_sandbox::SandboxMidiEvent {
                sample_offset: 0,
                data: [0xb0, 1, 0],
            })
        );

        assert!(track.release_timeline_voices(0));
        let ledger = track.timeline_midi_ledgers[processor]
            .as_ref()
            .expect("sandbox receives timeline MIDI");
        let counts = &ledger.note_counts;
        assert_eq!(counts[60].load(Ordering::Relaxed), 2);
        assert_eq!(ledger.sustain.load(Ordering::Relaxed), u16::MAX);

        // Processing consumes the saturated block and opens the next fixed slot.
        let _ = chain.process_block_rt(128);
        assert!(!track.release_timeline_voices(0));
        assert!(
            counts
                .iter()
                .all(|count| count.load(Ordering::Relaxed) == 0)
        );
        assert_eq!(ledger.sustain.load(Ordering::Relaxed), 0);

        let releases = chain.queued_midi_events_for_test();
        for channel in 0..16_u8 {
            assert!(releases.contains(&float_plugin_sandbox::SandboxMidiEvent {
                sample_offset: 0,
                data: [0xb0 | channel, 64, 0],
            }));
            assert_eq!(
                releases
                    .iter()
                    .filter(|event| event.data == [0x80 | channel, 60, 0])
                    .count(),
                2,
                "overlapping notes need one explicit off per accepted note-on"
            );
        }
    }

    #[test]
    fn stop_releases_all_256_overlapping_foreign_notes_across_queue_blocks() {
        let graph = external_midi_graph();
        let track = &graph.tracks[0];
        let processor = track
            .processors
            .iter()
            .position(|processor| {
                matches!(processor.processor, CompiledProcessorKind::SandboxGain(_))
            })
            .expect("fixture has a sandbox MIDI processor");
        let CompiledProcessorKind::SandboxGain(chain) = &track.processors[processor].processor
        else {
            unreachable!();
        };
        for _ in 0..256 {
            track.record_timeline_note(processor, 2, 60, true);
        }
        track.record_timeline_sustain(processor, 2, true);
        let ledger = track.timeline_midi_ledgers[processor]
            .as_ref()
            .expect("sandbox receives timeline MIDI");
        assert_eq!(
            ledger.note_counts[2 * 128 + 60].load(Ordering::Relaxed),
            256
        );

        assert!(track.release_timeline_voices(0));
        assert_eq!(ledger.note_counts[2 * 128 + 60].load(Ordering::Relaxed), 1);
        let first_block = chain.queued_midi_events_for_test();
        assert!(
            first_block.contains(&float_plugin_sandbox::SandboxMidiEvent {
                sample_offset: 0,
                data: [0xb2, 64, 0],
            })
        );
        assert_eq!(
            first_block
                .iter()
                .filter(|event| event.data == [0x82, 60, 0])
                .count(),
            float_plugin_sandbox::MAX_BLOCK_PARAM_EVENTS - 1,
            "the sustain release occupies one event slot"
        );

        let _ = chain.process_block_rt(128);
        assert!(!track.release_timeline_voices(0));
        assert_eq!(ledger.note_counts[2 * 128 + 60].load(Ordering::Relaxed), 0);
        let second_block = chain.queued_midi_events_for_test();
        assert_eq!(
            second_block
                .iter()
                .filter(|event| event.data == [0x82, 60, 0])
                .count(),
            1
        );
    }

    #[test]
    fn timeline_cc123_clears_only_its_channel_note_tracking() {
        let graph = external_midi_graph();
        let track = &graph.tracks[0];
        let processor = 0;
        track.record_timeline_note(processor, 2, 60, true);
        track.record_timeline_note(processor, 3, 60, true);
        track.record_timeline_controller(
            processor,
            2,
            MidiEventKind::ControlChange {
                controller: 123,
                value: 0,
            },
        );
        let counts = &track.timeline_midi_ledgers[processor]
            .as_ref()
            .expect("sandbox receives timeline MIDI")
            .note_counts;
        assert_eq!(counts[2 * 128 + 60].load(Ordering::Relaxed), 0);
        assert_eq!(counts[3 * 128 + 60].load(Ordering::Relaxed), 1);
    }

    #[test]
    fn retained_foreign_processor_keeps_note_ledger_for_stop_after_recompile() {
        let compiler = GraphCompiler::new().with_disabled_backends(DisabledPluginBackends::NONE);
        let old_project = external_midi_project("Before clip edit");
        let new_project = external_midi_project("After clip edit");
        let old_graph = compiler
            .compile(&old_project, &PlaybackMedia::new(), 1)
            .unwrap();
        let old_track = &old_graph.tracks[0];
        let processor = old_track
            .processors
            .iter()
            .position(|processor| {
                matches!(processor.processor, CompiledProcessorKind::SandboxGain(_))
            })
            .expect("fixture has retained foreign processor");
        old_track.record_timeline_sustain(processor, 2, true);
        old_track.record_timeline_note(processor, 2, 60, true);
        old_track.record_timeline_note(processor, 2, 60, true);
        let old_ledger = Arc::clone(old_track.timeline_midi_ledgers[processor].as_ref().unwrap());

        let pool = old_graph
            .builtin_processor_pool(&old_project)
            .without_builtins();
        let mut new_graph = compiler
            .compile_reusing(&new_project, &PlaybackMedia::new(), 2, &pool)
            .unwrap();
        let new_track = &mut new_graph.tracks[0];
        assert!(
            new_track.midi_notes.is_empty(),
            "the edit removed timeline notes"
        );
        new_track.midi_notes.push(CompiledMidiNote {
            clip_id: float_core::ClipId::from_uuid(uuid::Uuid::new_v4()),
            start_sample: 0,
            end_sample: 100,
            key: 60,
            velocity: 90,
            channel: 2,
            frequency_hz: 261.6256,
            muted: AtomicBool::new(false),
        });
        let new_processor = new_track
            .processors
            .iter()
            .position(|processor| {
                matches!(processor.processor, CompiledProcessorKind::SandboxGain(_))
            })
            .expect("retained foreign processor remains in new graph");
        let new_ledger = new_track.timeline_midi_ledgers[new_processor]
            .as_ref()
            .expect("foreign processor retains timeline MIDI ledger");
        assert!(Arc::ptr_eq(&old_ledger, new_ledger));
        let CompiledProcessorKind::SandboxGain(chain) =
            &new_track.processors[new_processor].processor
        else {
            unreachable!();
        };
        for index in 0..float_plugin_sandbox::MAX_BLOCK_PARAM_EVENTS {
            assert!(
                chain.push_midi_event(float_plugin_sandbox::SandboxMidiEvent {
                    sample_offset: 0,
                    data: [0xb0, 1, (index % 128) as u8],
                })
            );
        }
        new_track.queue_external_midi_events_at(1, 0, true, true);
        assert!(
            new_track
                .pending_external_midi_reset
                .load(Ordering::Acquire)
        );
        assert_eq!(
            new_ledger.note_counts[2 * 128 + 60].load(Ordering::Relaxed),
            2
        );
        assert_eq!(new_ledger.sustain.load(Ordering::Relaxed), 1 << 2);

        let _ = chain.process_block_rt(128);
        new_track.queue_external_midi_events_at(2, 0, true, false);
        assert!(
            !new_track
                .pending_external_midi_reset
                .load(Ordering::Acquire)
        );
        assert_eq!(
            new_ledger.note_counts[2 * 128 + 60].load(Ordering::Relaxed),
            1
        );
        assert_eq!(new_ledger.sustain.load(Ordering::Relaxed), 0);
        let released = chain.queued_midi_events_for_test();
        assert!(released.contains(&float_plugin_sandbox::SandboxMidiEvent {
            sample_offset: 0,
            data: [0xb2, 64, 0],
        }));
        assert_eq!(
            released
                .iter()
                .filter(|event| event.data == [0x82, 60, 0])
                .count(),
            2,
            "every accepted overlapping note-on needs an explicit note-off"
        );
        let note_off_index = released
            .iter()
            .position(|event| event.data == [0x82, 60, 0])
            .unwrap();
        let chased_note_on_index = released
            .iter()
            .rposition(|event| event.data == [0x92, 60, 90])
            .unwrap();
        assert!(note_off_index < chased_note_on_index);
    }

    #[test]
    fn stop_release_budget_keeps_remaining_channel_keys_for_later_blocks() {
        let graph = builtin_midi_graph();
        let track = &graph.tracks[0];
        let processor = 0;
        for channel in 0..16_u8 {
            track.record_timeline_sustain(processor, channel, true);
            for key in 0..128_u8 {
                track.record_timeline_note(processor, channel, key, true);
            }
        }
        let ledger = track.timeline_midi_ledgers[processor]
            .as_ref()
            .expect("built-in instrument receives timeline MIDI");
        let counts = &ledger.note_counts;

        assert!(track.release_timeline_voices(0));
        assert_eq!(ledger.sustain.load(Ordering::Relaxed), 0);
        assert_eq!(
            counts
                .iter()
                .filter(|count| count.load(Ordering::Relaxed) != 0)
                .count(),
            TIMELINE_MIDI_NOTE_STATES - (STOP_RELEASE_EVENT_BUDGET - 16),
            "sustain releases consume part of the bounded per-block budget"
        );
        assert!(track.release_timeline_voices(0));
        assert!(!track.release_timeline_voices(0));
        assert!(
            counts
                .iter()
                .all(|count| count.load(Ordering::Relaxed) == 0)
        );
    }

    #[test]
    fn live_panic_rechases_timeline_once_even_when_external_cleanup_retries() {
        let mut graph = builtin_midi_graph();
        let track = &mut graph.tracks[0];
        let processor = track.instrument_processors[0];
        track.midi_notes.push(CompiledMidiNote {
            clip_id: float_core::ClipId::from_uuid(uuid::Uuid::new_v4()),
            start_sample: 0,
            end_sample: 100_000,
            key: 60,
            velocity: 90,
            channel: 0,
            frequency_hz: 261.6256,
            muted: AtomicBool::new(false),
        });
        track.dispatch_builtin_midi(0, true, false);
        track.processors[processor].note_on_scoped(64, 100, 0, true);
        track.request_live_reset();
        assert!(track.reset_live_midi(0));
        assert_eq!(track.last_midi_sample.load(Ordering::Acquire), i64::MIN);
        track.dispatch_builtin_midi(1, true, true);
        let CompiledProcessorKind::BuiltIn(plugin) = &track.processors[processor].processor else {
            panic!("builtin");
        };
        let RtPluginProcessor::Synth(synth) = plugin.as_ref() else {
            panic!("synth");
        };
        assert_eq!(synth.active_voice_count(), 1);
        assert!(synth.has_voice_for_note(60));
        assert!(!synth.has_live_notes());
        assert!(track.reset_live_midi(0));
        assert_eq!(
            synth.active_voice_count(),
            1,
            "cleanup retries must not reset the chased timeline voice"
        );
    }

    #[test]
    fn reused_builtin_keeps_timeline_ledger_while_live_voice_is_held() {
        for keep_timeline_note in [false, true] {
            let project = builtin_midi_project();
            let compiler = GraphCompiler::default();
            let old = compiler
                .compile(&project, &PlaybackMedia::new(), 1)
                .unwrap();
            let track = &old.tracks[0];
            let processor = track.instrument_processors[0];
            track.processors[processor].note_on_scoped(64, 100, 0, true);
            track.processors[processor].note_on_scoped(60, 90, 0, false);
            track.record_timeline_note(processor, 0, 60, true);
            let ledger = track.timeline_midi_ledgers[processor].as_ref().unwrap();
            let pool = old.builtin_processor_pool(&project);
            let mut new = compiler
                .compile_reusing(&project, &PlaybackMedia::new(), 2, &pool)
                .unwrap();
            let track = &mut new.tracks[0];
            let processor = track.instrument_processors[0];
            assert!(Arc::ptr_eq(
                ledger,
                track.timeline_midi_ledgers[processor].as_ref().unwrap()
            ));
            if keep_timeline_note {
                track.midi_notes.push(CompiledMidiNote {
                    clip_id: float_core::ClipId::from_uuid(uuid::Uuid::new_v4()),
                    start_sample: 0,
                    end_sample: 100_000,
                    key: 60,
                    velocity: 90,
                    channel: 0,
                    frequency_hz: 261.6256,
                    muted: AtomicBool::new(false),
                });
            }
            track.dispatch_builtin_midi(1, true, true);
            let CompiledProcessorKind::BuiltIn(plugin) = &track.processors[processor].processor
            else {
                panic!("builtin");
            };
            let RtPluginProcessor::Synth(synth) = plugin.as_ref() else {
                panic!("synth");
            };
            for _ in 0..48_000 {
                synth.process_frame(&mut 0.0, &mut 0.0);
            }
            assert!(synth.has_live_notes());
            assert_eq!(
                synth.active_voice_count(),
                if keep_timeline_note { 2 } else { 1 }
            );
            assert_eq!(
                ledger.note_counts[60].load(Ordering::Relaxed),
                u32::from(keep_timeline_note)
            );
        }
    }

    #[test]
    fn seek_releases_timeline_voices_while_a_live_key_remains_held() {
        let graph = builtin_midi_graph();
        let track = &graph.tracks[0];
        let processor = track.instrument_processors[0];
        track.processors[processor].note_on_scoped(60, 100, 0, false);
        track.record_timeline_note(processor, 0, 60, true);
        graph.apply_live_note(track.id, 0, 64, 110, 0);
        let CompiledProcessorKind::BuiltIn(plugin) = &track.processors[processor].processor else {
            panic!("builtin fixture");
        };
        let RtPluginProcessor::Synth(synth) = plugin.as_ref() else {
            panic!("synth fixture");
        };
        assert!(synth.set_parameter("release_ms", 1.0));
        for _ in 0..128 {
            synth.process_frame(&mut 0.0, &mut 0.0);
        }
        track.dispatch_builtin_midi(1000, false, true);
        let ledger = track.timeline_midi_ledgers[processor].as_ref().unwrap();
        assert_eq!(ledger.note_counts[60].load(Ordering::Relaxed), 0);
        assert_eq!(track.live_notes[64].load(Ordering::Relaxed), 1);
        assert!(!track.pending_builtin_midi_reset.load(Ordering::Acquire));
        for _ in 0..2048 {
            synth.process_frame(&mut 0.0, &mut 0.0);
        }
        assert!(
            !synth.has_voice_for_note(60),
            "the timeline voice must finish releasing"
        );
        assert!(
            synth.has_voice_for_note(64),
            "the live audition must stay held"
        );
    }

    #[test]
    fn seek_keeps_an_older_same_pitch_editor_audition_and_releases_only_timeline_voice() {
        let graph = builtin_midi_graph();
        let track = &graph.tracks[0];
        let processor = track.instrument_processors[0];
        let instance = track.processors[processor].instance_id;
        assert!(graph.can_trigger_instrument_note(instance));
        graph.apply_event(BlockEvent {
            sample_offset: 0,
            event: RtEvent::InstrumentNote {
                instance,
                note: 60,
                velocity: 110,
            },
        });
        track.processors[processor].note_on_scoped(60, 100, 0, false);
        track.record_timeline_note(processor, 0, 60, true);
        let CompiledProcessorKind::BuiltIn(plugin) = &track.processors[processor].processor else {
            panic!("builtin fixture");
        };
        let RtPluginProcessor::Synth(synth) = plugin.as_ref() else {
            panic!("synth fixture");
        };
        assert!(synth.set_parameter("release_ms", 1.0));
        for _ in 0..128 {
            synth.process_frame(&mut 0.0, &mut 0.0);
        }
        track.dispatch_builtin_midi(1000, false, true);
        for _ in 0..2048 {
            synth.process_frame(&mut 0.0, &mut 0.0);
        }
        assert!(synth.has_live_notes());
        assert_eq!(synth.active_voice_count(), 1);
        assert_eq!(
            track.timeline_midi_ledgers[processor]
                .as_ref()
                .unwrap()
                .note_counts[60]
                .load(Ordering::Relaxed),
            0
        );
        assert!(graph.can_trigger_instrument_note(instance));
        graph.apply_event(BlockEvent {
            sample_offset: 0,
            event: RtEvent::InstrumentNote {
                instance,
                note: 60,
                velocity: 0,
            },
        });
        for _ in 0..2048 {
            synth.process_frame(&mut 0.0, &mut 0.0);
        }
        assert_eq!(synth.active_voice_count(), 0);
    }

    #[test]
    fn seek_and_loop_wrap_preserve_a_sustain_held_live_synth_voice() {
        let graph = builtin_midi_graph();
        let track = &graph.tracks[0];
        let processor = track.instrument_processors[0];
        track.processors[processor].note_on_scoped(60, 100, 0, true);
        track.processors[processor].midi_event_scoped(
            MidiEventKind::ControlChange {
                controller: 64,
                value: 127,
            },
            0,
            true,
        );
        track.processors[processor].note_off_scoped(60, 0, true);

        let CompiledProcessorKind::BuiltIn(plugin) = &track.processors[processor].processor else {
            panic!("builtin fixture");
        };
        let RtPluginProcessor::Synth(synth) = plugin.as_ref() else {
            panic!("synth fixture");
        };
        assert!(synth.has_live_notes(), "CC64 keeps the key-up voice held");
        assert_eq!(synth.active_voice_count(), 1);

        // A discontinuous source sample models both a seek and a loop wrap.
        track.dispatch_builtin_midi(1_000, false, true);
        track.dispatch_builtin_midi(0, false, true);
        assert!(synth.has_live_notes());
        assert_eq!(synth.active_voice_count(), 1);
        assert!(
            !track.pending_builtin_midi_reset.load(Ordering::Acquire),
            "a live sustain-held voice must not queue an instrument reset"
        );

        track.processors[processor].midi_event_scoped(
            MidiEventKind::ControlChange {
                controller: 64,
                value: 0,
            },
            0,
            true,
        );
        assert!(!synth.has_live_notes());
        track.dispatch_builtin_midi(1_000, false, true);
        assert_eq!(synth.active_voice_count(), 0);
    }

    #[test]
    fn timeline_pedal_release_preserves_live_sustain_owner() {
        let graph = builtin_midi_graph();
        let track = &graph.tracks[0];
        let processor = track.instrument_processors[0];
        graph.apply_event(BlockEvent {
            sample_offset: 0,
            event: RtEvent::MidiChannelMessage {
                track: track.id,
                status: 0xb0,
                data1: 64,
                data2: 127,
            },
        });
        track.processors[processor].note_on_scoped(60, 100, 0, true);
        track.processors[processor].note_off_scoped(60, 0, true);
        track.processors[processor].midi_event_scoped(
            MidiEventKind::ControlChange {
                controller: 64,
                value: 127,
            },
            0,
            false,
        );
        track.record_timeline_sustain(processor, 0, true);
        track.processors[processor].note_on_scoped(64, 100, 0, false);
        track.processors[processor].note_off_scoped(64, 0, false);
        assert!(!track.release_timeline_voices(0));
        let CompiledProcessorKind::BuiltIn(plugin) = &track.processors[processor].processor else {
            panic!("builtin");
        };
        let RtPluginProcessor::Synth(synth) = plugin.as_ref() else {
            panic!("synth");
        };
        for _ in 0..48_000 {
            synth.process_frame(&mut 0.0, &mut 0.0);
        }
        assert!(synth.has_live_notes());
        assert_eq!(
            synth.active_voice_count(),
            1,
            "timeline pedal-up releases only timeline-owned voice"
        );
        track.dispatch_builtin_midi(1_000, true, true);
        assert!(synth.has_live_notes());
        graph.apply_event(BlockEvent {
            sample_offset: 0,
            event: RtEvent::MidiChannelMessage {
                track: track.id,
                status: 0xb0,
                data1: 64,
                data2: 0,
            },
        });
        assert!(!synth.has_live_notes());
    }

    #[test]
    fn live_note_ledger_clears_after_final_matching_channel_release() {
        let graph = builtin_midi_graph();
        let track = &graph.tracks[0];
        for status in [0x99, 0x99, 0x89] {
            graph.apply_event(BlockEvent {
                sample_offset: 0,
                event: RtEvent::MidiChannelMessage {
                    track: track.id,
                    status,
                    data1: 60,
                    data2: 100,
                },
            });
        }
        assert_eq!(track.live_notes[9 * 128 + 60].load(Ordering::Relaxed), 1);
        graph.apply_event(BlockEvent {
            sample_offset: 0,
            event: RtEvent::MidiChannelMessage {
                track: track.id,
                status: 0x90,
                data1: 60,
                data2: 0,
            },
        });
        assert_eq!(track.live_notes[9 * 128 + 60].load(Ordering::Relaxed), 1);
        graph.apply_event(BlockEvent {
            sample_offset: 0,
            event: RtEvent::MidiChannelMessage {
                track: track.id,
                status: 0x89,
                data1: 60,
                data2: 0,
            },
        });
        assert!(
            track
                .live_notes
                .iter()
                .all(|count| count.load(Ordering::Relaxed) == 0)
        );
    }

    #[test]
    fn monitor_reset_drains_stale_notes_even_when_event_queue_is_full() {
        let graph = builtin_midi_graph();
        let track = graph.tracks[0].id;
        graph.apply_live_note(track, 0, 60, 110, 0);
        let (mut sender, mut receiver) = crate::event::event_queue(1);
        sender
            .send(
                128,
                BlockEvent {
                    sample_offset: 0,
                    event: RtEvent::NoteOn {
                        track,
                        key: 61,
                        velocity: 110,
                    },
                },
            )
            .unwrap();
        assert!(
            sender
                .send(
                    128,
                    BlockEvent {
                        sample_offset: 0,
                        event: RtEvent::NoteOff { track, key: 60 }
                    }
                )
                .is_err()
        );
        assert!(graph.request_live_midi_reset(track));
        graph.set_timeline_idle(true);
        let mut output = [0.0; 256];
        graph.render_block(
            0,
            &mut output,
            &mut receiver,
            TransportRenderContext {
                playing: false,
                recording: false,
                loop_enabled: false,
                loop_start: 0,
                loop_end: 0,
                timeline_epoch: 0,
            },
        );
        assert!(output.iter().all(|sample| *sample == 0.0));
        assert!(
            graph.tracks[0]
                .live_notes
                .iter()
                .all(|count| count.load(Ordering::Relaxed) == 0)
        );
        assert_eq!(graph.tracks[0].live_midi_reset.load(Ordering::Acquire), 0);
        graph.apply_live_note(track, 0, 62, 110, 0);
        graph.render_block(
            0,
            &mut output,
            &mut receiver,
            TransportRenderContext {
                playing: false,
                recording: false,
                loop_enabled: false,
                loop_start: 0,
                loop_end: 0,
                timeline_epoch: 0,
            },
        );
        assert!(output.iter().any(|sample| sample.abs() > 1.0e-6));
    }

    #[test]
    fn live_program_and_controllers_keep_external_midi_channel() {
        let graph = external_midi_graph();
        let track = &graph.tracks[0];
        let processor = track.external_midi_processors[0];
        let CompiledProcessorKind::SandboxGain(chain) = &track.processors[processor].processor
        else {
            panic!("sandbox fixture");
        };
        for (status, data1, data2) in [(0xc9, 7, 0), (0xb9, 64, 127), (0xe9, 4, 65)] {
            graph.apply_event(BlockEvent {
                sample_offset: 3,
                event: RtEvent::MidiChannelMessage {
                    track: track.id,
                    status,
                    data1,
                    data2,
                },
            });
        }
        let events = chain.queued_midi_events_for_test();
        for data in [[0xc9, 7, 0], [0xb9, 64, 127], [0xe9, 4, 65]] {
            assert!(events.contains(&float_plugin_sandbox::SandboxMidiEvent {
                sample_offset: 3,
                data
            }));
        }
    }

    #[test]
    fn rt_note_on_is_audible_while_transport_is_stopped() {
        let graph = builtin_midi_graph();
        let track = graph.tracks[0].id;
        let (mut sender, mut receiver) = crate::event::event_queue(8);
        sender
            .send(
                256,
                crate::event::BlockEvent {
                    sample_offset: 0,
                    event: crate::event::RtEvent::NoteOn {
                        track,
                        key: 60,
                        velocity: 110,
                    },
                },
            )
            .unwrap();
        let mut output = [0.0_f32; 512];
        graph.render_block(
            0,
            &mut output,
            &mut receiver,
            TransportRenderContext {
                playing: false,
                recording: false,
                loop_enabled: false,
                loop_start: 0,
                loop_end: 0,
                timeline_epoch: 0,
            },
        );
        assert!(output.iter().any(|sample| sample.abs() > 1.0e-6));
    }
}

#[cfg(test)]
mod mix_parameter_update_tests {
    use super::*;
    use float_core::Track;

    fn project(tracks: Vec<Track>) -> Project {
        let sample_rate = 48_000;
        let meta = float_core::ProjectMeta::new(
            1,
            float_core::ProjectId::from_uuid(uuid::Uuid::from_u128(0x995)),
            sample_rate,
            TempoMap::constant(sample_rate, 120.0).unwrap(),
            TimeSignature::new(4, 4).unwrap(),
        )
        .unwrap();
        Project::new(meta, tracks, float_core::MixerState::default(), Vec::new()).unwrap()
    }

    fn track(id: TrackId, volume: f64) -> Track {
        Track::from_parts(
            id,
            TrackKind::Audio,
            "Audio",
            Vec::new(),
            Vec::new(),
            Vec::new(),
            float_core::TrackMixState {
                volume: float_core::Db::new(volume).unwrap(),
                pan: float_core::Pan::CENTER,
                mute: false,
                solo: false,
            },
        )
    }

    #[test]
    fn mix_update_preflights_shape_and_keeps_the_click_free_gain_ramp() {
        let track_id = TrackId::from_uuid(uuid::Uuid::from_u128(0x996));
        let original = project(vec![track(track_id, 0.0)]);
        let changed_mix = project(vec![track(track_id, -4.0)]);
        let graph = GraphCompiler::default()
            .compile(&original, &PlaybackMedia::new(), 1)
            .unwrap();
        let parameter_revision = graph.parameter_revision();

        assert!(graph.can_update_mix_parameters(&changed_mix));
        assert!(graph.update_mix_parameters(&changed_mix));
        assert_eq!(
            graph.tracks[0].gain_db_bits.load(Ordering::Acquire),
            (-4.0_f64).to_bits()
        );
        assert_eq!(
            graph.tracks[0].mix_ramp_remaining.load(Ordering::Acquire),
            mix_ramp_samples(48_000)
        );
        assert_eq!(graph.parameter_revision(), parameter_revision + 1);

        let wrong_shape = project(vec![
            track(track_id, -8.0),
            track(TrackId::from_uuid(uuid::Uuid::from_u128(0x997)), 0.0),
        ]);
        assert!(!graph.can_update_mix_parameters(&wrong_shape));
        assert!(!graph.update_mix_parameters(&wrong_shape));
        assert_eq!(
            graph.tracks[0].gain_db_bits.load(Ordering::Acquire),
            (-4.0_f64).to_bits(),
            "failed preflight must not partially change the live graph"
        );
    }
}

#[cfg(test)]
mod offline_streaming_media_tests {
    use super::*;
    use float_core::{
        AudioClipContent, Clip, ClipContent, ClipExtent, ClipFades, ClipId, ClipPlacement, Db,
        MediaAsset, MediaStorageMode, ProjectId, SampleTime, TempoMap, TimeSignature, Track,
        TrackId, TrackKind, TrackMixState,
    };
    use std::time::{Duration, Instant};

    #[test]
    fn offline_audio_clip_matches_resident_media_after_streaming_ring_seek() {
        const SAMPLE_RATE: u32 = 48_000;
        const SOURCE_FRAMES: usize = 65_536;
        const SEEK_FRAME: u64 = 32_768;
        const RENDER_START: u64 = 512;
        const RENDER_FRAMES: usize = 128;

        let source = (0..SOURCE_FRAMES)
            .map(|frame| 0.1 + frame as f32 / SOURCE_FRAMES as f32 * 0.5)
            .collect::<Vec<_>>();
        let temp = tempfile::tempdir().unwrap();
        let proxy_path = temp.path().join("source.wav");
        let mut writer = hound::WavWriter::create(
            &proxy_path,
            hound::WavSpec {
                channels: 1,
                sample_rate: SAMPLE_RATE,
                bits_per_sample: 32,
                sample_format: hound::SampleFormat::Float,
            },
        )
        .unwrap();
        for sample in &source {
            writer.write_sample(*sample).unwrap();
        }
        writer.finalize().unwrap();

        let media_id = float_core::MediaId::from_uuid(uuid::Uuid::from_u128(0xfeed));
        let clip = Clip::new(
            ClipId::from_uuid(uuid::Uuid::from_u128(0xbeef)),
            ClipPlacement::Absolute {
                start: SampleTime::ZERO,
            },
            ClipExtent::samples(SOURCE_FRAMES as i64).unwrap(),
            ClipContent::Audio(
                AudioClipContent::new(
                    media_id,
                    SampleTime::ZERO,
                    SOURCE_FRAMES as i64,
                    float_core::StretchMode::None,
                )
                .unwrap(),
            ),
            ClipFades::default(),
            Db::UNITY,
        )
        .unwrap();
        let track_id = TrackId::from_uuid(uuid::Uuid::from_u128(0xcafe));
        let track = Track::with_clips(
            track_id,
            TrackKind::Audio,
            "Streaming source",
            vec![clip],
            TrackMixState::default(),
        );
        let meta = float_core::ProjectMeta::new(
            1,
            ProjectId::from_uuid(uuid::Uuid::from_u128(0xabcd)),
            SAMPLE_RATE,
            TempoMap::constant(SAMPLE_RATE, 120.0).unwrap(),
            TimeSignature::new(4, 4).unwrap(),
        )
        .unwrap();
        let project = Project::new(
            meta,
            vec![track],
            float_core::MixerState::default(),
            vec![MediaAsset::new(
                media_id,
                None,
                "media/proxy/source.wav",
                "fixture",
                MediaStorageMode::ProxyOnlyRecovered,
            )],
        )
        .unwrap();

        let streaming = float_media::MediaBuffer::from_streaming(
            float_media::StreamingProxy::open(&proxy_path, 256).unwrap(),
        );
        let first_clip = streaming.cursor(1_024, false).unwrap();
        let distant_clip = streaming.cursor(12_288, true).unwrap();
        assert_eq!(
            first_clip.sample_at(1_024, 0),
            source[1_024],
            "forward clip starts from its own prefetched window"
        );
        assert_eq!(
            distant_clip.sample_at(12_288, 0),
            source[12_288],
            "reverse clip starts from its own end window"
        );
        let resident =
            float_media::MediaBuffer::new(std::sync::Arc::<[f32]>::from(source), 1, SAMPLE_RATE)
                .unwrap();
        let compiler = GraphCompiler::new();
        let streaming_graph = compiler
            .compile(
                &project,
                &PlaybackMedia::from([(media_id, streaming.clone())]),
                1,
            )
            .unwrap();
        let resident_graph = compiler
            .compile(&project, &PlaybackMedia::from([(media_id, resident)]), 2)
            .unwrap();

        // Move the read-ahead window away from the render cursor and wait until
        // that sparse request is known to be resident. The worker is then in its
        // normal 2 ms sleep interval, making the rewind miss reproducible.
        let seek_sample = streaming.samples()[SEEK_FRAME as usize];
        let deadline = Instant::now() + Duration::from_secs(2);
        while streaming.sample_at(SEEK_FRAME as usize, 0) != seek_sample {
            assert!(
                Instant::now() < deadline,
                "read-ahead worker did not reach seek frame"
            );
            std::thread::yield_now();
        }
        let underruns_before = streaming.underruns();

        let mut actual = vec![0.0; RENDER_FRAMES * 2];
        let mut expected = vec![0.0; RENDER_FRAMES * 2];
        streaming_graph
            .render_offline_block_checked(RENDER_START, &mut actual)
            .unwrap();
        resident_graph
            .render_offline_block_checked(RENDER_START, &mut expected)
            .unwrap();
        let underrun_delta = streaming.underruns().saturating_sub(underruns_before);
        let first_difference = actual
            .iter()
            .zip(&expected)
            .position(|(actual, expected)| actual.to_bits() != expected.to_bits());
        eprintln!(
            "offline streaming repro: underrun_delta={underrun_delta}, first_difference={first_difference:?}"
        );

        assert_eq!(actual, expected, "offline audio must match resident media");
        assert_eq!(
            underrun_delta, 0,
            "offline reads must bypass the RT read-ahead ring"
        );

        // Prime the actual clip-local cursor beyond the usual 16K window, then
        // publish a structurally rebuilt graph at the next callback boundary.
        let cursor = streaming_graph.tracks[0].clips[0].cursor.as_ref().unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        while cursor.sample_at(SEEK_FRAME as usize, 0) != seek_sample {
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
        let (_, mut receiver) = crate::event_queue(8);
        let transport = crate::TransportRenderContext {
            playing: true,
            recording: false,
            loop_enabled: false,
            loop_start: 0,
            loop_end: 0,
            timeline_epoch: 0,
        };
        let mut block = [0.0_f32; 256];
        streaming_graph.render_block(SEEK_FRAME, &mut block, &mut receiver, transport);
        let mut pool = streaming_graph.builtin_processor_pool(&project);
        let rebuilt = compiler
            .compile_reusing(
                &project,
                &PlaybackMedia::from([(media_id, streaming.clone())]),
                2,
                &pool,
            )
            .unwrap();
        let before = streaming.underruns();
        rebuilt.render_block(SEEK_FRAME + 128, &mut block, &mut receiver, transport);
        assert!(block.iter().all(|sample| *sample > 0.0));
        assert_eq!(
            streaming.underruns(),
            before,
            "rebuild must reuse the active clip window"
        );

        // If the old reader cannot be reused, initialize from the active playhead.
        pool.clip_readers.clear();
        let replacement = compiler
            .compile_reusing(
                &project,
                &PlaybackMedia::from([(media_id, streaming.clone())]),
                3,
                &pool,
            )
            .unwrap();
        assert_eq!(
            replacement.tracks[0].clips[0]
                .cursor
                .as_ref()
                .unwrap()
                .sample_at(SEEK_FRAME as usize + 128, 0),
            streaming.samples()[SEEK_FRAME as usize + 128]
        );

        let clip_id = project.tracks()[0].clips()[0].id;
        let mut bus = float_core::CommandBus::new(project.clone());
        bus.apply_batch(
            float_core::Batch::new(
                "Pitch",
                vec![float_core::Command::SetClipPitch(
                    float_core::SetClipPitch {
                        clip: clip_id,
                        semitones: 3.0,
                    },
                )],
            ),
            float_core::ApplyContext::execute(
                float_core::Actor::User,
                float_core::Timestamp::new(1),
                float_core::CommandPolicy::for_level(float_core::PermissionLevel::ExecuteSafe, 8),
            ),
        )
        .unwrap();
        let transformed = compiler
            .compile_reusing(
                bus.project(),
                &PlaybackMedia::from([(media_id, streaming.clone())]),
                4,
                &pool,
            )
            .unwrap();
        assert!(transformed.tracks[0].clips[0].precompiled.is_some());
        assert!(
            transformed.tracks[0].clips[0].cursor.is_none(),
            "precompiled audio must not allocate another read-ahead window"
        );
    }
}

#[cfg(test)]
mod variable_sandbox_block_tests {
    //! Variable host-block contract for the one-block sandbox pipeline.
    //!
    //! The sandbox returns the *previous* callback's audio on each RT call, so
    //! [`float_plugin_sandbox::SandboxGainChain::process_bus_buffers_rt_block`]
    //! reports `output_frames` from `last_block_frames` *before* the current
    //! call (0 on the warmup call). The graph pushes exactly that many frames
    //! into each [`crate::bus_stage::LatencyFifo`] and pops the current
    //! call's frames, which telescopes FIFO depth to `delay - current` instead
    //! of growing it. These tests lock that ruling in and reject the
    //! `min(previous, current)` / `output_frames = current` proposal: at a
    //! 960 -> 480 step (scaled to 128 -> 64 here, same 2:1 ratio) it would
    //! discard half of the previous block's samples.
    use float_plugin_sandbox::{SandboxBusBuffer, SandboxGainChain};
    use std::sync::atomic::Ordering;

    fn bus_left(bus: &SandboxBusBuffer, frame: usize) -> f32 {
        f32::from_bits(bus.left()[frame].load(Ordering::Relaxed))
    }

    fn bus_right(bus: &SandboxBusBuffer, frame: usize) -> f32 {
        f32::from_bits(bus.right()[frame].load(Ordering::Relaxed))
    }

    fn fill_stereo(bus: &SandboxBusBuffer, frames: usize, base: f32) {
        for frame in 0..frames {
            bus.left()[frame].store((base + frame as f32).to_bits(), Ordering::Relaxed);
            bus.right()[frame].store((-(base + frame as f32)).to_bits(), Ordering::Relaxed);
        }
    }

    #[test]
    fn rt_bus_block_reports_previous_frames_and_preserves_samples() {
        let chain = SandboxGainChain::local_fallback(0);
        let capacity = chain.block_frames();
        assert_eq!(capacity, 128);
        let inputs = [SandboxBusBuffer::new(0, 2, capacity)];
        let outputs = [SandboxBusBuffer::new(0, 2, capacity)];

        // Warmup: nothing to return yet; the initial `last_block_frames` is 0.
        fill_stereo(&inputs[0], 128, 1000.0);
        let warmup = chain.process_bus_buffers_rt_block(128, &inputs, &outputs);
        assert!(
            !warmup.ready,
            "first block after publish is silence, not audio"
        );
        assert_eq!(warmup.output_frames, 0, "warmup reports the initial 0");

        // Shrink 128 -> 64: the full 128-sample previous block must survive.
        // `min(previous, current)` would report 64 and drop 64 samples here.
        fill_stereo(&inputs[0], 64, 2000.0);
        let shrunk = chain.process_bus_buffers_rt_block(64, &inputs, &outputs);
        assert!(shrunk.ready);
        assert_eq!(
            shrunk.output_frames, 128,
            "output_frames is the previous callback's frames, not current"
        );
        for frame in 0..128 {
            assert_eq!(bus_left(&outputs[0], frame), 1000.0 + frame as f32);
            assert_eq!(bus_right(&outputs[0], frame), -(1000.0 + frame as f32));
        }

        // Grow 64 -> 128: only the 64 valid previous frames are reported, and
        // the tail beyond them is out of contract (the graph pushes only
        // `0..output_frames`, see `run_stages`).
        fill_stereo(&inputs[0], 128, 3000.0);
        let grown = chain.process_bus_buffers_rt_block(128, &inputs, &outputs);
        assert!(grown.ready);
        assert_eq!(grown.output_frames, 64);
        for frame in 0..64 {
            assert_eq!(bus_left(&outputs[0], frame), 2000.0 + frame as f32);
            assert_eq!(bus_right(&outputs[0], frame), -(2000.0 + frame as f32));
        }

        assert_eq!(
            chain.underrun_count(),
            0,
            "local fallback always completes; silence here is warmup, not underrun"
        );
    }

    #[test]
    fn random_variable_chunks_preserve_every_sample_in_order() {
        let chain = SandboxGainChain::local_fallback(0);
        let capacity = chain.block_frames();
        let inputs = [SandboxBusBuffer::new(0, 2, capacity)];
        let outputs = [SandboxBusBuffer::new(0, 2, capacity)];

        // Deterministic LCG chunks in 1..=capacity; no RNG dependency.
        let mut state: u64 = 0x1234_5678_9abc_def1;
        let mut next_chunk = move || {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            1 + (state >> 33) as usize % capacity
        };

        let mut published: Vec<f32> = Vec::new();
        let mut collected: Vec<f32> = Vec::new();
        let mut first = true;
        for call in 0..60 {
            let frames = next_chunk();
            let base = 10_000.0 + call as f32 * 1_000.0;
            fill_stereo(&inputs[0], frames, base);
            published.extend((0..frames).map(|frame| base + frame as f32));
            let block = chain.process_bus_buffers_rt_block(frames, &inputs, &outputs);
            if first {
                assert!(!block.ready);
                assert_eq!(block.output_frames, 0);
                first = false;
                continue;
            }
            assert!(block.ready, "local fallback never underruns");
            collected.extend((0..block.output_frames).map(|frame| bus_left(&outputs[0], frame)));
        }
        // The pipeline delays by exactly one block: everything published
        // except the final in-flight block has arrived, in order, with no
        // growth, loss, or duplication.
        let last_chunk = published.len() - collected.len();
        assert!(last_chunk > 0 && last_chunk <= capacity);
        assert_eq!(collected, &published[..published.len() - last_chunk]);
        assert_eq!(chain.underrun_count(), 0);
    }

    #[test]
    fn graph_fifo_telescopes_instead_of_growing_under_variable_chunks() {
        use crate::bus_stage::LatencyFifo;

        // Mirrors the `run_stages` contract exactly: push the previous
        // callback's block, pop the current callback's frames.
        fn drive(delay: usize, chunks: &[usize], input: &[f32]) -> Vec<f32> {
            let fifo = LatencyFifo::new(delay);
            let mut previous: &[f32] = &[];
            let mut offset = 0;
            let mut output = Vec::new();
            for &frames in chunks {
                for &sample in previous {
                    fifo.push(sample);
                }
                previous = &input[offset..offset + frames];
                offset += frames;
                output.extend((0..frames).map(|_| fifo.pop()));
            }
            output
        }

        // Exact 960 -> 480 -> 960 cadence: a fixed 960-frame delay, no loss.
        let input = (1..=2400).map(|value| value as f32).collect::<Vec<_>>();
        let output = drive(960, &[960, 480, 960], &input);
        assert_eq!(output.len(), 2400);
        assert!(output[..960].iter().all(|sample| *sample == 0.0));
        assert_eq!(&output[960..], &input[..1440]);

        // Many random chunks against the bounded capacity (2 * 960): the
        // delay stays exactly one graph block for every chunking.
        let mut state: u64 = 0x0fed_cba9_8765_4321;
        let mut chunks = Vec::new();
        let mut total = 0;
        while chunks.len() < 48 {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let frames = 1 + (state >> 33) as usize % 960;
            chunks.push(frames);
            total += frames;
        }
        let input = (1..=total).map(|value| value as f32).collect::<Vec<_>>();
        let output = drive(960, &chunks, &input);
        assert_eq!(output.len(), total);
        assert!(output[..960].iter().all(|sample| *sample == 0.0));
        assert_eq!(&output[960..], &input[..total - 960]);
    }
}
