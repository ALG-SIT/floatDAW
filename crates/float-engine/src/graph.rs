//! v3 §5 Phase 0 Track(ClipPlayer→Gain/Pan→Mute/Solo)→Master graph compiler.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU8, AtomicU32, AtomicU64, Ordering};

use float_clap_host_adapter::{
    RetainedClapChain, RetainedClapSpec, RetainedMidiEvent, RetainedMidiMessage, RetainedNoteEvent,
    RetainedParameterEvent,
};
use float_core::{
    AutomationLaneState, AutomationTarget, BeatTick, ClipExtent, ClipPlacement, CurveShape,
    DurationValue, Fade, FadeCurve, InstanceId, MediaId, MeterMap, MidiEventKind, PluginBusPort,
    Project, StretchMode, TempoMap, TrackId, TrackKind,
};
use float_media::MediaBuffer;
use float_plugin::RtPluginProcessor;
use float_plugin_sandbox::{PluginHealth, SandboxBusRole, SandboxGainChain, SandboxParameterEvent};
use thiserror::Error;

use crate::{AutomationWrite, BlockEvent, RtEvent, RtTrackParameter};
use crate::{GainReductionSnapshot, MasterMeterSnapshot, MasterSpectrumSnapshot};

const MAX_HOSTED_BLOCK_FRAMES: usize = 4_096;
const MAX_PLUGIN_BUS_BUFFER_FRAMES: usize = 4_096;
const MAX_HOSTED_EVENTS: usize = 4_096;
const MIDI_SYNTH_GAIN: f32 = 0.12;
const MIX_RAMP_MILLISECONDS: u32 = 15;
const EFFECT_RAMP_MILLISECONDS: u32 = 30;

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
    /// Plugin bus endpoints are persisted but not yet consumed by the graph compiler.
    #[error("plugin bus routing is not supported by this graph compiler")]
    UnsupportedPluginBusRouting,
    /// An audio clip referenced a buffer not loaded by the media Service.
    #[error("media {0:?} is not loaded for playback")]
    MissingMedia(MediaId),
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

/// One effect that was bypassed while compiling a playable degraded graph.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GraphCompileWarning {
    /// Stable machine-readable warning code.
    pub code: &'static str,
    /// Affected effect instance.
    pub instance_id: InstanceId,
}

/// Runtime health for one plug-in instance in the compiled graph.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginHealthSnapshot {
    /// Affected effect instance.
    pub instance_id: InstanceId,
    /// Current sandbox health classification.
    pub health: PluginHealth,
    /// Whether the plugin's latency is clamped because it exceeds MAX_SANDBOX_LATENCY_SAMPLES.
    pub latency_clamped: bool,
    /// The raw (unclamped) latency reported by the plugin.
    pub raw_latency: u32,
}

/// v3 §5 Service-side compiler from immutable Project snapshot to direct RT references.
#[derive(Clone, Default)]
pub struct GraphCompiler {
    project_dir: Option<PathBuf>,
    disabled_backends: DisabledPluginBackends,
    disabled_plugins: std::collections::HashSet<String>,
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
            project_dir: None,
            disabled_backends: DisabledPluginBackends::from_env(),
            disabled_plugins: Default::default(),
        }
    }

    /// Creates a compiler that can resolve content-addressed plug-in state.
    pub fn with_project_dir(project_dir: impl Into<PathBuf>) -> Self {
        Self {
            project_dir: Some(project_dir.into()),
            disabled_backends: DisabledPluginBackends::from_env(),
            disabled_plugins: Default::default(),
        }
    }

    /// Overrides the environment-derived backend bypass set (tests, degrade matrix).
    pub fn with_disabled_backends(mut self, disabled: DisabledPluginBackends) -> Self {
        self.disabled_backends = disabled;
        self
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
        if project
            .mixer()
            .sends()
            .iter()
            .any(|send| send.source_output.is_some() || send.destination_input.is_some())
        {
            return Err(GraphCompileError::UnsupportedPluginBusRouting);
        }
        let any_solo = project.tracks().iter().any(|track| {
            matches!(track.kind(), TrackKind::Audio | TrackKind::Midi) && track.solo()
        });
        let mut tracks = Vec::new();
        let mut warnings = Vec::new();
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
                if !has_active_plugin_automation(track, effect.id())
                    && let Some(chain) = pool.adopt_foreign(effect, project.meta().sample_rate())
                {
                    processors.push(CompiledProcessor {
                        instance_id: effect.id(),
                        plugin_id: effect.plugin_id().id.clone(),
                        bypassed: AtomicBool::new(!effect.enabled()),
                        latency_samples: AtomicU32::new(chain.latency_samples()),
                        processor: CompiledProcessorKind::SandboxGain(chain),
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
                    if effect.plugin_id().id != "dev.floatdaw.sandbox-gain-test" {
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
                        let Ok(chain) = SandboxGainChain::new_vst3_with_options(
                            &target.bundle,
                            target.class_id.as_deref(),
                            float_plugin_sandbox::SandboxPrepareOptions {
                                sample_rate: f64::from(project.meta().sample_rate()),
                                ..Default::default()
                            },
                        ) else {
                            warnings.push(GraphCompileWarning {
                                code: "plugin_instantiate_failed",
                                instance_id: effect.id(),
                            });
                            continue;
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
                        let processor = CompiledProcessor {
                            instance_id: effect.id(),
                            plugin_id: effect.plugin_id().id.clone(),
                            bypassed: AtomicBool::new(!effect.enabled()),
                            latency_samples: std::sync::atomic::AtomicU32::new(
                                chain.latency_samples(),
                            ),
                            processor: CompiledProcessorKind::SandboxGain(Arc::new(chain)),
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
                    let chain = SandboxGainChain::new(effect.latency_samples());
                    if let Some(state) = state.as_deref()
                        && chain.load_state(state).is_err()
                    {
                        warnings.push(GraphCompileWarning {
                            code: "plugin_state_load_failed",
                            instance_id: effect.id(),
                        });
                        continue;
                    }
                    let processor = CompiledProcessor {
                        instance_id: effect.id(),
                        plugin_id: effect.plugin_id().id.clone(),
                        bypassed: AtomicBool::new(!effect.enabled()),
                        latency_samples: std::sync::atomic::AtomicU32::new(
                            effect.latency_samples().saturating_add(
                                float_plugin_sandbox::SANDBOX_TRANSPORT_LATENCY_BLOCKS
                                    * float_plugin_sandbox::DEFAULT_SANDBOX_BLOCK_FRAMES as u32,
                            ),
                        ),
                        processor: CompiledProcessorKind::SandboxGain(Arc::new(chain)),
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
                    let Ok(chain) = SandboxGainChain::new_au_with_options(
                        &effect.plugin_id().id,
                        float_plugin_sandbox::SandboxPrepareOptions {
                            sample_rate: f64::from(project.meta().sample_rate()),
                            ..Default::default()
                        },
                    ) else {
                        warnings.push(GraphCompileWarning {
                            code: "plugin_instantiate_failed",
                            instance_id: effect.id(),
                        });
                        continue;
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
                    let processor = CompiledProcessor {
                        instance_id: effect.id(),
                        plugin_id: effect.plugin_id().id.clone(),
                        bypassed: AtomicBool::new(!effect.enabled()),
                        latency_samples: AtomicU32::new(chain.latency_samples()),
                        processor: CompiledProcessorKind::SandboxGain(Arc::new(chain)),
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
                let processor = match effect.plugin_id().backend {
                    float_core::PluginBackendKind::BuiltIn => match state.as_deref() {
                        // A persisted state blob is the authority, so never adopt.
                        Some(state) => RtPluginProcessor::builtin_from_state(
                            &effect.plugin_id().id,
                            project.meta().sample_rate(),
                            state,
                            effect.latency_samples(),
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
                            None => RtPluginProcessor::builtin(
                                &effect.plugin_id().id,
                                project.meta().sample_rate(),
                                &BTreeMap::new(),
                                effect.latency_samples(),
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
                        processors.push(CompiledProcessor {
                            instance_id: effect.id(),
                            plugin_id: effect.plugin_id().id.clone(),
                            bypassed: AtomicBool::new(!effect.enabled()),
                            latency_samples: std::sync::atomic::AtomicU32::new(latency_samples),
                            processor: CompiledProcessorKind::BuiltIn(processor),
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
                        let precompiled = if audio.stretch == StretchMode::None
                            && audio.pitch_semitones.abs() < 1.0e-9
                        {
                            None
                        } else {
                            let channels = usize::from(buffer.channels());
                            let mut source =
                                Vec::with_capacity(source_len.saturating_mul(channels));
                            for frame in source_start..source_start.saturating_add(source_len) {
                                for channel in 0..channels {
                                    source.push(buffer.sample_at(frame, channel));
                                }
                            }
                            let pitched = float_dsp::pitch_shift_interleaved(
                                &source,
                                channels,
                                audio.pitch_semitones,
                                float_dsp::WsolaQuality::High,
                            );
                            let factor = match audio.stretch {
                                StretchMode::None => 1.0,
                                StretchMode::Rate(factor) => factor,
                                StretchMode::FitMusicalLength => {
                                    timeline_len as f64 / source_len.max(1) as f64
                                }
                            };
                            let rendered = if (factor - 1.0).abs() < 1.0e-9 {
                                pitched
                            } else {
                                float_dsp::wsola_stretch_interleaved(
                                    &pitched,
                                    channels,
                                    factor,
                                    float_dsp::WsolaQuality::High,
                                )
                            };
                            source_start = 0;
                            source_len = rendered.len() / channels;
                            Some(Arc::new(rendered))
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
            let instrument_processors = processors
                .iter()
                .enumerate()
                .filter_map(|(index, processor)| processor.is_instrument().then_some(index))
                .collect();
            let external_midi_processors = processors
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
            tracks.push(CompiledTrack {
                has_external_instrument,
                chain_latency: std::sync::atomic::AtomicU32::new(chain_latency),
                id: track.id(),
                kind: track.kind(),
                clips,
                midi_notes,
                midi_events,
                sample_rate: project.meta().sample_rate(),
                processors,
                instrument_processors,
                external_midi_processors,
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
        let bus_order = topological_bus_order(&tracks, &sends)?;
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
        Ok(CompiledGraph {
            generation,
            parameter_revision: AtomicU64::new(0),
            tracks,
            sends,
            bus_order,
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
            accent_click,
            normal_click,
        })
    }
}

fn topological_bus_order(
    tracks: &[CompiledTrack],
    sends: &[CompiledSend],
) -> Result<Vec<usize>, GraphCompileError> {
    let buses = tracks
        .iter()
        .enumerate()
        .filter_map(|(index, track)| (track.kind == TrackKind::Bus).then_some(index))
        .collect::<Vec<_>>();
    let mut indegree = vec![0_usize; tracks.len()];
    for send in sends.iter().filter(|send| send.enabled) {
        if tracks[send.source].kind == TrackKind::Bus {
            indegree[send.destination] += 1;
        }
    }
    let mut order = Vec::with_capacity(buses.len());
    let mut emitted = vec![false; tracks.len()];
    while order.len() < buses.len() {
        let Some(bus) = buses
            .iter()
            .copied()
            .find(|&bus| !emitted[bus] && indegree[bus] == 0)
        else {
            return Err(GraphCompileError::RoutingCycle);
        };
        emitted[bus] = true;
        order.push(bus);
        for send in sends
            .iter()
            .filter(|send| send.enabled && send.source == bus)
        {
            indegree[send.destination] -= 1;
        }
    }
    Ok(order)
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

/// Prebuilt Phase 0 RT graph. It performs no allocation, locking, lookup, or I/O.
pub struct CompiledGraph {
    generation: u64,
    parameter_revision: AtomicU64,
    tracks: Vec<CompiledTrack>,
    sends: Vec<CompiledSend>,
    bus_order: Vec<usize>,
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
    pub(crate) accent_click: Arc<Vec<f32>>,
    pub(crate) normal_click: Arc<Vec<f32>>,
}

impl CompiledGraph {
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
                        latency_samples: chain.latency_samples(),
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
        for track in live_project.tracks() {
            for effect in track.chain().iter() {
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
                if let CompiledProcessorKind::BuiltIn(builtin) = &processor.processor {
                    entries.insert(
                        processor.instance_id,
                        PooledProcessor {
                            plugin_id: processor.plugin_id.clone(),
                            sample_rate: self.sample_rate,
                            live_params: live_params
                                .remove(&processor.instance_id)
                                .unwrap_or_default(),
                            processor: Arc::clone(builtin),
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
                        },
                    );
                }
            }
        }
        BuiltinProcessorPool { entries, foreign }
    }

    /// Returns effects bypassed during degraded compilation.
    pub fn warnings(&self) -> &[GraphCompileWarning] {
        &self.warnings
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
                    latency_clamped: false,
                    raw_latency: 0,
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
                        latency_clamped: is_clamped,
                        raw_latency: raw_lat,
                    });
                    let current_lat = processor.latency_samples.load(Ordering::Acquire);
                    let dynamic_lat = chain.dynamic_latency_samples();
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
    }

    /// Returns dynamic plugin parameters keyed by instance.
    pub fn plugin_parameters(
        &self,
    ) -> std::collections::HashMap<InstanceId, Vec<float_plugin_sandbox::SandboxParameterInfo>>
    {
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

    /// Captures every live external processor's opaque state outside the RT path.
    pub(crate) fn capture_external_plugin_states(
        &self,
    ) -> Result<Vec<(InstanceId, Vec<u8>)>, GraphCompileError> {
        let mut states = Vec::new();
        for track in &self.tracks {
            for processor in &track.processors {
                let state = match &processor.processor {
                    CompiledProcessorKind::BuiltIn(_) => continue,
                    CompiledProcessorKind::SandboxGain(chain) => {
                        chain.save_state().map_err(|error| {
                            GraphCompileError::PluginStateCapture {
                                instance: processor.instance_id,
                                message: error.to_string(),
                            }
                        })?
                    }
                    CompiledProcessorKind::Hosted { chain_index, .. } => track
                        .hosted_chain
                        .as_ref()
                        .ok_or_else(|| GraphCompileError::PluginStateCapture {
                            instance: processor.instance_id,
                            message: "hosted CLAP chain is unavailable".to_owned(),
                        })?
                        .save_state(*chain_index)
                        .map_err(|error| GraphCompileError::PluginStateCapture {
                            instance: processor.instance_id,
                            message: error.to_string(),
                        })?,
                };
                states.push((processor.instance_id, state));
            }
        }
        Ok(states)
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

    pub(crate) fn render_block(
        &self,
        timeline_start: u64,
        output: &mut [f32],
        events: &mut crate::event::RtEventReceiver,
    ) {
        self.render_block_impl(timeline_start, output, Some(events));
        self.master_meter.capture(output);
    }

    pub(crate) fn set_note_chase_enabled(&self, enabled: bool) {
        self.note_chase_enabled.store(enabled, Ordering::Relaxed);
    }

    pub(crate) fn declick_ramp_samples(&self) -> u32 {
        mix_ramp_samples(self.sample_rate)
    }

    pub(crate) fn effect_declick_ramp_samples(&self) -> u32 {
        self.sample_rate.saturating_mul(EFFECT_RAMP_MILLISECONDS) / 1_000
    }

    /// Renders through the same compiled graph code without an RT event source.
    pub fn render_offline_block(&self, timeline_start: u64, output: &mut [f32]) {
        self.render_block_impl(timeline_start, output, None);
        self.master_meter.capture(output);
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
                let Some(gain) = processor.take_gain_reduction() else {
                    continue;
                };
                let gain_reduction_db = if gain <= 0.0 {
                    120.0
                } else {
                    (-20.0 * gain.log10()).clamp(0.0, 120.0)
                };
                meters.push(GainReductionSnapshot {
                    instance_id: processor.instance_id,
                    gain_reduction_db,
                });
            }
        }
        meters
    }

    pub(crate) fn capture_master_output(&self, output: &[f32]) {
        self.master_meter.capture(output);
    }

    pub(crate) fn can_render_static_tracks_parallel(&self) -> bool {
        self.master.is_none()
            && self.sends.is_empty()
            && self.tracks.iter().all(|track| {
                track.hosted_chain.is_none()
                    && !track.has_sandbox_gain()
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
    ) {
        let offline = events.is_none();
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
            for processor in &track.processors {
                if let CompiledProcessorKind::SandboxGain(chain) = &processor.processor {
                    let _ = chain.begin_block(frames);
                }
            }
        }
        for frame_offset in 0..frames {
            if let Some(receiver) = events.as_deref_mut() {
                while receiver
                    .peek()
                    .is_some_and(|event| event.sample_offset as usize <= frame_offset)
                {
                    if let Some(event) = receiver.pop() {
                        self.apply_event(event);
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
                        );
                    } else if track.has_sandbox_gain() {
                        track.render_sandbox_input_sample(
                            timeline_sample,
                            frame_offset,
                            self.note_chase_enabled.load(Ordering::Relaxed),
                        );
                    } else {
                        let mut left = 0.0;
                        let mut right = 0.0;
                        track.render_sample_pre_fader(
                            timeline_sample,
                            tempo,
                            self.note_chase_enabled.load(Ordering::Relaxed),
                            &mut left,
                            &mut right,
                        );
                        self.track_pre_fader_scratch[track_index][frame_offset].store(left, right);
                        track.apply_mix(timeline_sample, &mut left, &mut right);
                        self.track_output_scratch[track_index][frame_offset].store(left, right);
                    }
                }
            }
        }
        for (track_index, track) in self.tracks.iter().enumerate() {
            if !matches!(track.kind, TrackKind::Audio | TrackKind::Midi) {
                continue;
            }
            let Some(chain) = &track.hosted_chain else {
                continue;
            };
            let _ = chain.process();
            for frame in 0..frames {
                let Some((mut left, mut right)) = chain.output_frame(frame) else {
                    continue;
                };
                self.track_pre_fader_scratch[track_index][frame].store(left, right);
                let timeline_sample = timeline_start.saturating_add(frame as u64) as i64;
                track.apply_mix(timeline_sample, &mut left, &mut right);
                self.track_output_scratch[track_index][frame].store(left, right);
            }
        }
        for (track_index, track) in self.tracks.iter().enumerate() {
            if !matches!(track.kind, TrackKind::Audio | TrackKind::Midi) {
                continue;
            }
            let Some(chain) = track.sandbox_gain_chain() else {
                continue;
            };
            process_sandbox_block(chain, frames, offline);
            for frame in 0..frames {
                let Some((mut left, mut right)) = chain.output_frame(frame) else {
                    continue;
                };
                self.track_pre_fader_scratch[track_index][frame].store(left, right);
                let timeline_sample = timeline_start.saturating_add(frame as u64) as i64;
                track.apply_mix(timeline_sample, &mut left, &mut right);
                self.track_output_scratch[track_index][frame].store(left, right);
            }
        }

        // Every source is rendered once. Buses complete in dependency order so a bus
        // output can feed later buses without re-running any stateful processor.
        for &track_index in &self.bus_order {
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
                let timeline_sample = timeline_start.saturating_add(frame as u64) as i64;
                if track.hosted_chain.is_some() {
                    track.set_hosted_input_sample(timeline_sample, frame, left, right);
                } else if track.has_sandbox_gain() {
                    track.set_sandbox_input_sample(timeline_sample, frame, left, right);
                } else {
                    track.process_input_sample_pre_fader(
                        timeline_sample,
                        self.tempo_at_sample(timeline_sample),
                        &mut left,
                        &mut right,
                    );
                    self.track_pre_fader_scratch[track_index][frame].store(left, right);
                    track.apply_mix(timeline_sample, &mut left, &mut right);
                    self.track_output_scratch[track_index][frame].store(left, right);
                }
            }
            self.finish_external_track_to_scratch(track_index, timeline_start, frames, offline);
        }

        for frame in 0..frames {
            let mut left = 0.0;
            let mut right = 0.0;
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
            if let Some(master_index) = self.master {
                let master = &self.tracks[master_index];
                let timeline_sample = timeline_start.saturating_add(frame as u64) as i64;
                if master.hosted_chain.is_some() {
                    master.set_hosted_input_sample(timeline_sample, frame, left, right);
                } else if master.has_sandbox_gain() {
                    master.set_sandbox_input_sample(timeline_sample, frame, left, right);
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
            if master.hosted_chain.is_some() || master.has_sandbox_gain() {
                self.finish_external_track_to_output(
                    master_index,
                    timeline_start,
                    frames,
                    output,
                    offline,
                );
            }
        }
    }

    fn finish_external_track_to_scratch(
        &self,
        track_index: usize,
        timeline_start: u64,
        frames: usize,
        offline: bool,
    ) {
        let track = &self.tracks[track_index];
        if let Some(chain) = &track.hosted_chain {
            let _ = chain.process();
            for frame in 0..frames {
                if let Some((mut left, mut right)) = chain.output_frame(frame) {
                    self.track_pre_fader_scratch[track_index][frame].store(left, right);
                    let timeline_sample = timeline_start.saturating_add(frame as u64) as i64;
                    track.apply_mix(timeline_sample, &mut left, &mut right);
                    self.track_output_scratch[track_index][frame].store(left, right);
                }
            }
        } else if let Some(chain) = track.sandbox_gain_chain() {
            process_sandbox_block(chain, frames, offline);
            for frame in 0..frames {
                if let Some((mut left, mut right)) = chain.output_frame(frame) {
                    self.track_pre_fader_scratch[track_index][frame].store(left, right);
                    let timeline_sample = timeline_start.saturating_add(frame as u64) as i64;
                    track.apply_mix(timeline_sample, &mut left, &mut right);
                    self.track_output_scratch[track_index][frame].store(left, right);
                }
            }
        }
    }

    fn finish_external_track_to_output(
        &self,
        track_index: usize,
        timeline_start: u64,
        frames: usize,
        output: &mut [f32],
        offline: bool,
    ) {
        let track = &self.tracks[track_index];
        if let Some(chain) = &track.hosted_chain {
            let _ = chain.process();
            for frame in 0..frames {
                if let Some((mut left, mut right)) = chain.output_frame(frame) {
                    let timeline_sample = timeline_start.saturating_add(frame as u64) as i64;
                    track.apply_mix(timeline_sample, &mut left, &mut right);
                    output[frame * 2] = left;
                    output[frame * 2 + 1] = right;
                }
            }
        } else if let Some(chain) = track.sandbox_gain_chain() {
            process_sandbox_block(chain, frames, offline);
            for frame in 0..frames {
                if let Some((mut left, mut right)) = chain.output_frame(frame) {
                    let timeline_sample = timeline_start.saturating_add(frame as u64) as i64;
                    track.apply_mix(timeline_sample, &mut left, &mut right);
                    output[frame * 2] = left;
                    output[frame * 2 + 1] = right;
                }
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
            RtEvent::NoteOn { track, .. } | RtEvent::NoteOff { track, .. } => {
                let _ = self.tracks.iter().find(|candidate| candidate.id == track);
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

    fn apply_midi_event(&self, track_id: TrackId, kind: MidiEventKind, sample_offset: u32) {
        let Some(track) = self
            .tracks
            .iter()
            .find(|candidate| candidate.id == track_id)
        else {
            return;
        };
        for &processor in &track.instrument_processors {
            track.processors[processor].midi_event(kind);
        }
        for &processor in &track.external_midi_processors {
            track.processors[processor].midi_event_external(
                track.hosted_chain.as_ref(),
                kind,
                sample_offset,
            );
        }
    }

    fn tempo_at_sample(&self, timeline_sample: i64) -> f64 {
        let segments = self.tempo_map.segments();
        let index = segments
            .partition_point(|segment| segment.start_sample().get() <= timeline_sample)
            .saturating_sub(1);
        segments[index].bpm()
    }
}

fn mix_ramp_samples(sample_rate: u32) -> u32 {
    (sample_rate / 1_000 * MIX_RAMP_MILLISECONDS).max(1)
}

impl Drop for CompiledGraph {
    fn drop(&mut self) {
        for track in &self.tracks {
            for processor in &track.processors {
                if let CompiledProcessorKind::SandboxGain(chain) = &processor.processor
                    && Arc::strong_count(chain) == 1
                {
                    chain.shutdown_child();
                }
            }
        }
        assert!(
            !self.drop_audit.swap(true, Ordering::AcqRel),
            "compiled graph dropped more than once"
        );
    }
}

struct CompiledTrack {
    id: TrackId,
    kind: TrackKind,
    clips: Vec<CompiledClip>,
    midi_notes: Vec<CompiledMidiNote>,
    midi_events: Vec<CompiledMidiEvent>,
    sample_rate: u32,
    processors: Vec<CompiledProcessor>,
    instrument_processors: Vec<usize>,
    external_midi_processors: Vec<usize>,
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
    fn render_sample_pre_fader(
        &self,
        timeline_sample: i64,
        tempo: f64,
        note_chase_enabled: bool,
        left: &mut f32,
        right: &mut f32,
    ) {
        let mut track_left = 0.0;
        let mut track_right = 0.0;
        let source_sample = timeline_sample
            .saturating_sub(i64::from(self.compensated_delay.load(Ordering::Acquire)));
        for clip in &self.clips {
            clip.render_sample(source_sample, &mut track_left, &mut track_right);
        }
        if !self.instrument_processors.is_empty() {
            let previous = self.last_midi_sample.swap(source_sample, Ordering::AcqRel);
            if previous.checked_add(1) != Some(source_sample) {
                for &processor in &self.instrument_processors {
                    self.processors[processor].reset_instrument();
                }
                self.for_each_controller_chase(source_sample, |kind| {
                    for &processor in &self.instrument_processors {
                        self.processors[processor].midi_event(kind);
                    }
                });
                if note_chase_enabled {
                    for note in &self.midi_notes {
                        if note.active_at(source_sample) {
                            for &processor in &self.instrument_processors {
                                self.processors[processor].note_on(note.key, note.velocity);
                            }
                        }
                    }
                }
            }
            for event in &self.midi_events {
                if event.event_at(source_sample) {
                    for &processor in &self.instrument_processors {
                        self.processors[processor].midi_event(event.kind);
                    }
                }
            }
            for note in &self.midi_notes {
                if note.note_off_at(source_sample) {
                    for &processor in &self.instrument_processors {
                        self.processors[processor].note_off(note.key);
                    }
                }
            }
            for note in &self.midi_notes {
                if note.note_on_at(source_sample) {
                    for &processor in &self.instrument_processors {
                        self.processors[processor].note_on(note.key, note.velocity);
                    }
                }
            }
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

    fn set_sandbox_input_sample(
        &self,
        timeline_sample: i64,
        frame_offset: usize,
        left: f32,
        right: f32,
    ) {
        let Some(chain) = self.sandbox_gain_chain() else {
            return;
        };
        for lane in &self.automation {
            if let Some(value) = lane.rendered_value(timeline_sample.max(0) as u64) {
                self.processors[lane.processor].set_parameter_rt(
                    self.hosted_chain.as_ref(),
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
    ) {
        let Some(chain) = &self.hosted_chain else {
            return;
        };
        let mut left = 0.0;
        let mut right = 0.0;
        let source_sample = timeline_sample
            .saturating_sub(i64::from(self.compensated_delay.load(Ordering::Acquire)));
        self.queue_external_midi_events(source_sample, frame_offset, note_chase_enabled);
        for clip in &self.clips {
            clip.render_sample(source_sample, &mut left, &mut right);
        }
        if !self.has_external_instrument {
            for note in &self.midi_notes {
                note.render_sample(source_sample, self.sample_rate, &mut left, &mut right);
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

    fn has_sandbox_gain(&self) -> bool {
        self.sandbox_gain_chain().is_some()
    }

    fn sandbox_gain_chain(&self) -> Option<&SandboxGainChain> {
        self.processors.iter().find_map(|processor| {
            if let CompiledProcessorKind::SandboxGain(chain) = &processor.processor {
                Some(chain.as_ref())
            } else {
                None
            }
        })
    }

    fn render_sandbox_input_sample(
        &self,
        timeline_sample: i64,
        frame_offset: usize,
        note_chase_enabled: bool,
    ) {
        // Mute and solo silence a track at the mix point, never at its chain input:
        // the effect chain keeps running so the DSP state stays tied to the timeline
        // position and unmuting resumes with current audio. The built-in and hosted
        // paths always worked this way; the sandbox path used to return early here,
        // which made the audible result of the same mute depend on the plug-in
        // backend and left the child's pipeline holding pre-mute audio (phase 0086,
        // audit finding 4).
        let Some(chain) = self.sandbox_gain_chain() else {
            return;
        };
        let mut left = 0.0;
        let mut right = 0.0;
        let source_sample = timeline_sample
            .saturating_sub(i64::from(self.compensated_delay.load(Ordering::Acquire)));
        self.queue_external_midi_events(source_sample, frame_offset, note_chase_enabled);
        for clip in &self.clips {
            clip.render_sample(source_sample, &mut left, &mut right);
        }
        if !self.has_external_instrument {
            for note in &self.midi_notes {
                note.render_sample(source_sample, self.sample_rate, &mut left, &mut right);
            }
        }
        for lane in &self.automation {
            if let Some(value) = lane.rendered_value(timeline_sample.max(0) as u64) {
                self.processors[lane.processor].set_parameter_rt(
                    self.hosted_chain.as_ref(),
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
        let sample_offset = frame_offset as u32;
        let previous = self.last_midi_sample.swap(source_sample, Ordering::AcqRel);
        if previous.checked_add(1) != Some(source_sample) {
            for (index, note) in self.midi_notes.iter().enumerate() {
                if self.midi_notes[..index]
                    .iter()
                    .any(|previous| previous.key == note.key)
                {
                    continue;
                }
                for &processor in &self.external_midi_processors {
                    self.processors[processor].note_off_external(
                        self.hosted_chain.as_ref(),
                        note.key,
                        sample_offset,
                    );
                }
            }
            self.for_each_controller_chase(source_sample, |kind| {
                for &processor in &self.external_midi_processors {
                    self.processors[processor].midi_event_external(
                        self.hosted_chain.as_ref(),
                        kind,
                        sample_offset,
                    );
                }
            });
            if note_chase_enabled {
                for note in &self.midi_notes {
                    if note.active_at(source_sample) {
                        for &processor in &self.external_midi_processors {
                            self.processors[processor].note_on_external(
                                self.hosted_chain.as_ref(),
                                note.key,
                                note.velocity,
                                sample_offset,
                            );
                        }
                    }
                }
            }
        }
        for event in &self.midi_events {
            if event.event_at(source_sample) {
                for &processor in &self.external_midi_processors {
                    self.processors[processor].midi_event_external(
                        self.hosted_chain.as_ref(),
                        event.kind,
                        sample_offset,
                    );
                }
            }
        }
        for note in &self.midi_notes {
            if note.note_off_at(source_sample) {
                for &processor in &self.external_midi_processors {
                    self.processors[processor].note_off_external(
                        self.hosted_chain.as_ref(),
                        note.key,
                        sample_offset,
                    );
                }
            }
        }
        for note in &self.midi_notes {
            if note.note_on_at(source_sample) {
                for &processor in &self.external_midi_processors {
                    self.processors[processor].note_on_external(
                        self.hosted_chain.as_ref(),
                        note.key,
                        note.velocity,
                        sample_offset,
                    );
                }
            }
        }
    }

    fn for_each_controller_chase(&self, source_sample: i64, dispatch: impl FnMut(MidiEventKind)) {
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
    foreign: HashMap<InstanceId, PooledForeignProcessor>,
}

struct PooledForeignProcessor {
    effect: float_core::EffectInstance,
    sample_rate: u32,
    processor: Arc<SandboxGainChain>,
}

struct PooledProcessor {
    plugin_id: String,
    sample_rate: u32,
    /// Parameters the processor holds, or `None` when they cannot be predicted.
    live_params: Option<BTreeMap<String, f64>>,
    processor: Arc<RtPluginProcessor>,
}

impl BuiltinProcessorPool {
    fn adopt_foreign(
        &self,
        effect: &float_core::EffectInstance,
        sample_rate: u32,
    ) -> Option<Arc<SandboxGainChain>> {
        let entry = self.foreign.get(&effect.id())?;
        (entry.effect == *effect && entry.sample_rate == sample_rate)
            .then(|| Arc::clone(&entry.processor))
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
    ) -> Option<Arc<RtPluginProcessor>> {
        let entry = self.entries.get(&instance)?;
        (entry.plugin_id == plugin_id
            && entry.sample_rate == sample_rate
            && entry.live_params.as_ref() == Some(params))
        .then(|| Arc::clone(&entry.processor))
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
}

fn for_each_controller_chase(
    events: &[CompiledMidiEvent],
    source_sample: i64,
    mut dispatch: impl FnMut(MidiEventKind),
) {
    dispatch(MidiEventKind::PitchBend { value: 8_192 });
    let mut pitch_bend = None;
    let mut pressure = None;
    for event in events {
        if event.sample >= source_sample || event.muted.load(Ordering::Acquire) {
            continue;
        }
        match event.kind {
            MidiEventKind::PitchBend { .. } => pitch_bend = Some(event.kind),
            MidiEventKind::ChannelPressure { .. } => pressure = Some(event.kind),
            MidiEventKind::ControlChange { .. } => {}
        }
    }
    if let Some(kind) = pitch_bend {
        dispatch(kind);
    }
    dispatch(MidiEventKind::ChannelPressure { value: 0 });
    if let Some(kind) = pressure {
        dispatch(kind);
    }
    for (index, event) in events.iter().enumerate() {
        let MidiEventKind::ControlChange { controller, .. } = event.kind else {
            continue;
        };
        if events[..index].iter().any(|previous| {
            matches!(
                previous.kind,
                MidiEventKind::ControlChange {
                    controller: previous_controller,
                    ..
                } if previous_controller == controller
            )
        }) {
            continue;
        }
        dispatch(MidiEventKind::ControlChange {
            controller,
            value: 0,
        });
        let mut latest = None;
        for candidate in events {
            if candidate.sample >= source_sample || candidate.muted.load(Ordering::Acquire) {
                continue;
            }
            if matches!(
                candidate.kind,
                MidiEventKind::ControlChange {
                    controller: candidate_controller,
                    ..
                } if candidate_controller == controller
            ) {
                latest = Some(candidate.kind);
            }
        }
        if let Some(kind) = latest {
            dispatch(kind);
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

fn process_sandbox_block(chain: &SandboxGainChain, frames: usize, offline: bool) {
    if offline {
        let _ = chain.process_block_offline(frames);
    } else {
        let _ = chain.process_block_rt(frames);
    }
}

fn midi_event_bytes(kind: MidiEventKind) -> [u8; 3] {
    match kind {
        MidiEventKind::PitchBend { value } => {
            let value = value.min(16_383);
            [0xE0, (value & 0x7f) as u8, ((value >> 7) & 0x7f) as u8]
        }
        MidiEventKind::ControlChange { controller, value } => {
            [0xB0, controller.min(127), value.min(127)]
        }
        MidiEventKind::ChannelPressure { value } => [0xD0, value.min(127), 0],
    }
}

impl CompiledProcessor {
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

    fn note_on(&self, note: u8, velocity: u8) {
        if let CompiledProcessorKind::BuiltIn(processor) = &self.processor {
            processor.note_on(note, velocity);
        }
    }

    fn note_off(&self, note: u8) {
        if let CompiledProcessorKind::BuiltIn(processor) = &self.processor {
            processor.note_off(note);
        }
    }

    fn midi_event(&self, kind: MidiEventKind) {
        if let CompiledProcessorKind::BuiltIn(processor) = &self.processor {
            match kind {
                MidiEventKind::PitchBend { value } => processor.pitch_bend(value.min(16_383)),
                MidiEventKind::ControlChange { controller, value } => {
                    processor.control_change(controller.min(127), value.min(127));
                }
                MidiEventKind::ChannelPressure { value } => {
                    processor.channel_pressure(value.min(127));
                }
            }
        }
    }

    fn midi_event_external(
        &self,
        hosted_chain: Option<&RetainedClapChain>,
        kind: MidiEventKind,
        sample_offset: u32,
    ) -> bool {
        let data = midi_event_bytes(kind);
        match &self.processor {
            CompiledProcessorKind::Hosted { chain_index, .. } => {
                hosted_chain.is_some_and(|chain| {
                    chain.push_midi_event(
                        *chain_index,
                        RetainedMidiEvent {
                            sample_offset,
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
        sample_offset: u32,
    ) -> bool {
        match &self.processor {
            CompiledProcessorKind::Hosted { chain_index, .. } => {
                hosted_chain.is_some_and(|chain| {
                    chain.push_note_event(
                        *chain_index,
                        RetainedNoteEvent {
                            sample_offset,
                            key: note,
                            velocity,
                            note_on: true,
                        },
                    )
                })
            }
            CompiledProcessorKind::SandboxGain(processor) => {
                processor.push_note_event(float_plugin_sandbox::SandboxNoteEvent {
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
        sample_offset: u32,
    ) -> bool {
        match &self.processor {
            CompiledProcessorKind::Hosted { chain_index, .. } => {
                hosted_chain.is_some_and(|chain| {
                    chain.push_note_event(
                        *chain_index,
                        RetainedNoteEvent {
                            sample_offset,
                            key: note,
                            velocity: 0,
                            note_on: false,
                        },
                    )
                })
            }
            CompiledProcessorKind::SandboxGain(processor) => {
                processor.push_note_event(float_plugin_sandbox::SandboxNoteEvent {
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
                crate::event::RtPluginParameter::Vst3ParamId(parameter_id),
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
            CompiledProcessorKind::BuiltIn(processor) => processor.process_frame(left, right),
            CompiledProcessorKind::SandboxGain(_) => {}
            CompiledProcessorKind::Hosted { .. } => {}
        }
    }

    fn take_gain_reduction(&self) -> Option<f32> {
        match &self.processor {
            CompiledProcessorKind::BuiltIn(processor) => processor.take_gain_reduction(),
            CompiledProcessorKind::SandboxGain(_) | CompiledProcessorKind::Hosted { .. } => None,
        }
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
    frequency_hz: f64,
    muted: std::sync::atomic::AtomicBool,
}

struct CompiledMidiEvent {
    clip_id: float_core::ClipId,
    sample: i64,
    kind: MidiEventKind,
    muted: AtomicBool,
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

    fn note_on_at(&self, timeline_sample: i64) -> bool {
        !self.muted.load(Ordering::Acquire) && timeline_sample == self.start_sample
    }

    fn note_off_at(&self, timeline_sample: i64) -> bool {
        timeline_sample == self.end_sample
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
    fn render_sample(&self, timeline_sample: i64, left: &mut f32, right: &mut f32) {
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
        } else {
            let source_left = self.buffer.sample_at(source_frame, 0);
            let source_right = if channels == 1 {
                source_left
            } else {
                self.buffer.sample_at(source_frame, 1)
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
        let pool = first.builtin_processor_pool(&project);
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
        for_each_controller_chase(&events, 100, |kind| seek.push(kind));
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
        for_each_controller_chase(&events, 25, |kind| loop_wrap.push(kind));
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
    fn external_midi_encoding_uses_standard_pitch_bend_cc_and_pressure_messages() {
        assert_eq!(
            midi_event_bytes(MidiEventKind::PitchBend { value: 0x2345 }),
            [0xE0, 0x45, 0x46]
        );
        assert_eq!(
            midi_event_bytes(MidiEventKind::ControlChange {
                controller: 64,
                value: 127,
            }),
            [0xB0, 64, 127]
        );
        assert_eq!(
            midi_event_bytes(MidiEventKind::ChannelPressure { value: 99 }),
            [0xD0, 99, 0]
        );
    }
}
