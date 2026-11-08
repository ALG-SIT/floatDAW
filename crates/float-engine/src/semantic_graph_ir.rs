//! Public reusable semantic graph lowering and latency reference component.
//!
//! It lowers a validated borrowed [`Project`] snapshot into owned stable nodes and ordered
//! edges. Callers supply runtime port layouts and per-port latency by instance ID. This is a
//! semantic IR and latency reference, not the runtime's graph executor or a qualification of
//! the production scheduling profile. Lowering and latency evaluation run off the RT path;
//! signed content-time mapping belongs to the runtime, not this `u64` latency model.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

#[cfg(test)]
thread_local! {
    static GROUP_INPUT_VISITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
fn group_input_visit() {
    GROUP_INPUT_VISITS.with(|visits| visits.set(visits.get() + 1));
}

use float_core::{
    AutomationLane, Clip, EffectInstance, InstanceId, LoopRegion, PluginBusPort, Project, TempoMap,
    TrackId, TrackKind,
};

/// Stable semantic node identity. UUID-backed project identities remain unchanged.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum NodeId {
    /// Explicit silent audio source for a MIDI track awaiting its instrument.
    Silence(TrackId),
    /// Source belonging to one project track.
    Source(TrackId),
    /// A persisted processor instance.
    Processor(InstanceId),
    /// MIDI-event to audio instrument instance.
    Instrument(InstanceId),
    /// Track's pre/post fader mix gain stage.
    GainPan(TrackId),
    /// Explicit signal tap immediately before the fader.
    PreFaderTap(TrackId),
    /// Explicit signal tap immediately after the fader.
    PostFaderTap(TrackId),
    /// Track's explicit summing point.
    Mix(TrackId),
    /// Project's explicit final output.
    Output,
}

/// Semantic processing role.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NodeKind {
    /// Audio or event source for a project track.
    Source,
    /// Persisted effect or processor instance.
    Processor,
    /// MIDI event to audio instrument instance.
    Instrument,
    /// Track gain and pan stage.
    GainPan,
    /// Signal tap before the track fader.
    PreFaderTap,
    /// Signal tap after the track fader.
    PostFaderTap,
    /// Track summing point.
    Mix,
    /// Final project output node.
    Output,
}

/// Stable port identity. Plugin ports are keyed by owning instance and declared bus index.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum PortId {
    /// Default audio port or the event port where applicable.
    Main,
    /// MIDI/event stream port.
    Event,
    /// A plugin's declared bus, identified by instance and bus index.
    PluginBus {
        /// Instance that owns the bus.
        instance: InstanceId,
        /// Declared bus index on that instance.
        bus: u32,
    },
}

/// Explicit processing location for a send.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tap {
    /// Tap before the source track fader.
    PreFader,
    /// Tap after the source track fader.
    PostFader,
    /// Tap at a plugin's output.
    PluginOutput,
    /// Tap at a plugin's input.
    PluginInput,
    /// Ordinary main signal route.
    Main,
}

/// Semantic edge; order in `GraphIr.edges` preserves source summation order.
#[derive(Clone, Debug, PartialEq)]
pub struct Edge {
    /// Semantic node supplying this edge.
    pub source: NodeId,
    /// Port on the source node.
    pub source_port: PortId,
    /// Semantic node receiving this edge.
    pub destination: NodeId,
    /// Port on the destination node.
    pub destination_port: PortId,
    /// Routing location represented by this edge.
    pub tap: Tap,
    /// Linear-routing gain expressed in decibels.
    pub gain_db: f64,
    /// Whether the persisted route is enabled.
    pub enabled: bool,
    /// Source mute behavior as present in the legacy Project graph. Ordinary pre-fader
    /// sends and plugin-output taps bypass mute; ordinary post-fader sends follow it.
    pub mute_follows: bool,
    /// Explicit adapter/port latency in frames, independent of plugin intrinsic latency.
    pub declared_latency_frames: u64,
    /// Track fader applied after a mid-chain plugin output tap, when present.
    pub fader_track: Option<TrackId>,
    /// Original Project flag retained even when legacy plugin-output taps ignore it.
    pub pre_fader_requested: Option<bool>,
}

/// Project model retained for an audio source.
#[derive(Clone, Debug, PartialEq)]
pub struct SourceModel {
    /// Persistent identity of the source track.
    pub track: TrackId,
    /// Clips retained from the project snapshot.
    pub clips: Vec<Clip>,
    /// Automation lanes retained from the project snapshot.
    pub automation: Vec<AutomationLane>,
    /// Project track type that determines source semantics.
    pub kind: TrackKind,
}

/// Persisted track fader state retained for semantic gain and mute evaluation.
#[derive(Clone, Debug, PartialEq)]
pub struct TrackMixModel {
    /// Persistent identity of the mixed track.
    pub track: TrackId,
    /// Persisted track gain in decibels.
    pub gain_db: f64,
    /// Persisted pan value.
    pub pan: f64,
    /// Whether the track is muted.
    pub muted: bool,
    /// Whether the track is soloed.
    pub solo: bool,
    /// Automation lanes affecting track mixing.
    pub automation: Vec<AutomationLane>,
}

/// Persisted processor identity and state, including repeated plugin class IDs as separate nodes.
#[derive(Clone, Debug, PartialEq)]
pub struct ProcessorModel {
    /// Persistent identity of this plugin instance.
    pub instance: InstanceId,
    /// Plugin class identifier; distinct instances remain distinct processors.
    pub plugin_id: float_core::PluginId,
    /// Stable slot identity within its owning track chain.
    pub stable_slot_id: String,
    /// Persisted parameter values keyed by parameter identifier.
    pub params: BTreeMap<String, f64>,
    /// Optional reference to persisted plugin state.
    pub state_ref: Option<float_core::StateBlobRef>,
    /// Optional media references indexed by plugin media slot.
    pub media_slots: Vec<Option<float_core::MediaId>>,
    /// Whether processing is enabled in the project. Disabling does not erase
    /// declared latency: executors admitting bypass must provide its dry delay.
    pub enabled: bool,
    /// Plugin-reported intrinsic latency in sample frames.
    pub reported_latency_frames: u64,
}

/// Explicit runtime-only port and latency metadata keyed by persistent instance identity.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InstanceCaps {
    /// Runtime-declared input bus indices.
    pub input_buses: BTreeSet<u32>,
    /// Runtime-declared output bus indices.
    pub output_buses: BTreeSet<u32>,
    /// Channel counts for declared input buses.
    pub input_channels: BTreeMap<u32, u16>,
    /// Channel counts for declared output buses.
    pub output_channels: BTreeMap<u32, u16>,
    /// Adapter or port latency for each input bus, in sample frames.
    pub input_latency_frames: BTreeMap<u32, u64>,
    /// Adapter or port latency for each output bus, in sample frames.
    pub output_latency_frames: BTreeMap<u32, u64>,
    /// Explicit backend-declared main output bus. Auxiliary buses are never inferred as main.
    pub main_output_bus: Option<u32>,
    /// Runtime-resolved processor role. MIDI-track foreign instruments set this explicitly.
    pub role: InstanceRole,
}

/// Runtime-resolved processing role for a plugin instance.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum InstanceRole {
    #[default]
    /// The instance processes audio as an effect.
    Effect,
    /// The instance converts MIDI events into audio.
    Instrument,
}

/// Resource ceilings. Units are counts and frames, and values are never clamped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Capacity {
    /// Maximum number of semantic nodes accepted by lowering.
    pub max_nodes: usize,
    /// Maximum number of semantic edges accepted by lowering.
    pub max_edges: usize,
    /// Maximum allowed accumulated delay in sample frames.
    pub max_delay_frames: u64,
    /// Sample format supported by this semantic compiler.
    pub sample_format: SampleFormat,
}

/// Audio sample format presented to the semantic compiler.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SampleFormat {
    /// Planar 32-bit floating-point samples.
    PlanarF32,
    /// An unsupported format tag, retained to report validation failures explicitly.
    Unsupported(u32),
}

/// Semantic graph lowered from the borrowed project snapshot.
#[derive(Clone, Debug, PartialEq)]
pub struct GraphIr {
    /// Persistent identity of the source project.
    pub project_id: float_core::ProjectId,
    /// Tempo mapping copied from the project snapshot.
    pub tempo_map: TempoMap,
    /// Loop region copied from the project snapshot.
    pub loop_region: LoopRegion,
    /// Project transport metadata carried with this graph snapshot.
    /// Project sample rate in samples per second.
    pub sample_rate: u32,
    /// Meter changes copied from the project snapshot.
    pub meter_map: float_core::MeterMap,
    /// Audio and event source models in project order.
    pub sources: Vec<SourceModel>,
    /// Processor models in track-chain order.
    pub processors: Vec<ProcessorModel>,
    /// Persisted track mix state in project order.
    pub track_mix: Vec<TrackMixModel>,
    /// Stable semantic node sequence, including the output node.
    pub nodes: Vec<NodeId>,
    /// Ordered routes; source summation order follows this sequence.
    pub edges: Vec<Edge>,
    /// Resource limits used to produce this IR.
    pub capacity: Capacity,
}

/// Frame-accurate latency result for each semantic node input and output.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LatencyPlan {
    /// Arrival latency at each node input, in sample frames.
    pub input_arrival_frames: HashMap<NodeId, u64>,
    /// Accumulated latency at each node output, in sample frames.
    pub output_lag_frames: HashMap<NodeId, u64>,
    /// Output arrival by exact plugin instance and bus index.
    /// Output arrival latency indexed by plugin instance and bus index.
    pub output_port_lag_frames: HashMap<(InstanceId, u32), u64>,
    /// Per-edge compensation delay, aligned with [`GraphIr::edges`].
    pub edge_pdc_frames: Vec<u64>,
    /// Arrival latency at the final project output, in sample frames.
    pub final_output_lag_frames: u64,
}

/// Discrete lowering and validation failures.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LowerError {
    /// The project failed core validation.
    InvalidProject,
    /// No master track is designated.
    MissingMaster,
    /// A route or master refers to a track absent from the snapshot.
    UnknownTrack(TrackId),
    /// A project processor has no runtime capability entry.
    UnknownInstance(InstanceId),
    /// A route refers to a bus absent from runtime capabilities.
    UnknownPort {
        /// Persistent identity of the plugin instance.
        instance: InstanceId,
        /// Missing bus index.
        bus: u32,
        /// Direction in which the bus was expected.
        direction: &'static str,
    },
    /// A declared plugin bus has an invalid channel count.
    InvalidChannels {
        /// Persistent identity of the plugin instance.
        instance: InstanceId,
        /// Bus whose channel count is invalid.
        bus: u32,
        /// Reported channel count.
        channels: u16,
    },
    /// The requested sample format is unsupported by this reference component.
    UnsupportedSampleFormat(u32),
    /// The project contains a track kind outside the supported semantic model.
    UnsupportedTrackKind(TrackKind),
    /// The lowered routing graph contains a directed cycle.
    Cycle,
    /// The lowered graph exceeds its configured node ceiling.
    NodeCapacity {
        /// Required node count.
        required: usize,
        /// Configured node ceiling.
        maximum: usize,
    },
    /// The lowered graph exceeds its configured edge ceiling.
    EdgeCapacity {
        /// Required edge count.
        required: usize,
        /// Configured edge ceiling.
        maximum: usize,
    },
    /// Required latency compensation exceeds its configured delay ceiling.
    DelayCapacity {
        /// Required accumulated delay in frames.
        required_frames: u64,
        /// Configured delay ceiling in frames.
        maximum_frames: u64,
    },
    /// The project uses a semantic feature this model does not represent.
    UnsupportedSemantic(&'static str),
    /// A route connects ports with different channel counts.
    ChannelMismatch {
        /// Channel count at the edge source.
        source_channels: u16,
        /// Channel count expected at the edge destination.
        destination_channels: u16,
    },
}

/// Lower a validated project snapshot.
///
/// The project is borrowed and never mutated. `caps` supplies actual bus IDs, channel
/// counts, and per-port technical latency; `capacity.max_delay_frames` is in sample frames.
/// Node and edge order follow project track, chain, then send order. Main routing defaults
/// explicitly to the designated master. Unsupported routing fails instead of being inferred.
pub fn lower_project(
    project: &Project,
    caps: &HashMap<InstanceId, InstanceCaps>,
    capacity: Capacity,
) -> Result<GraphIr, LowerError> {
    lower_project_with_port_routes(project, caps, capacity, None)
}

/// Lowers a project whose plugin port routes were already resolved by the shared
/// production route compiler.
///
/// With `admitted_port_sends`, a send that names a plugin bus is lowered only
/// when its index in `project.mixer().sends()` is admitted; the compiler drops
/// the others with `plugin_bus_route_unavailable`, so the semantic graph omits
/// them too. Admitted routes keep the compiler's mono/stereo channel adaptation
/// instead of requiring equal channel counts. Ordinary sends are unaffected.
pub(crate) fn lower_project_with_port_routes(
    project: &Project,
    caps: &HashMap<InstanceId, InstanceCaps>,
    capacity: Capacity,
    admitted_port_sends: Option<&HashSet<usize>>,
) -> Result<GraphIr, LowerError> {
    if let SampleFormat::Unsupported(tag) = capacity.sample_format {
        return Err(LowerError::UnsupportedSampleFormat(tag));
    }
    project.validate().map_err(|_| LowerError::InvalidProject)?;
    let tracks: HashMap<_, _> = project.tracks().iter().map(|t| (t.id(), t)).collect();
    let master = project
        .mixer()
        .master_track()
        .ok_or(LowerError::MissingMaster)?;
    if !tracks.contains_key(&master) {
        return Err(LowerError::UnknownTrack(master));
    }
    let mut member_to_bus = HashMap::new();
    for group in project.track_groups() {
        #[cfg(test)]
        group_input_visit();
        for member in &group.members {
            #[cfg(test)]
            group_input_visit();
            member_to_bus.entry(*member).or_insert(group.bus);
        }
    }
    let instance_tracks: HashMap<_, _> = project
        .tracks()
        .iter()
        .flat_map(|track| track.chain().iter().map(move |fx| (fx.id(), track.id())))
        .collect();
    let instrument_instances: HashSet<_> = project
        .tracks()
        .iter()
        .filter(|track| track.kind() == TrackKind::Midi)
        .filter_map(|track| track.chain().first().map(EffectInstance::id))
        .collect();
    let mut nodes = vec![NodeId::Output];
    let mut sources = Vec::new();
    let mut processors = Vec::new();
    let mut track_mix = Vec::new();
    let mut edges = Vec::new();
    for track in project.tracks() {
        if track.kind() == TrackKind::Master {
            continue;
        }
        if !matches!(
            track.kind(),
            TrackKind::Audio | TrackKind::Midi | TrackKind::Bus
        ) {
            return Err(LowerError::UnsupportedTrackKind(track.kind()));
        }
        let source = NodeId::Source(track.id());
        let mix = NodeId::Mix(track.id());
        let gp = NodeId::GainPan(track.id());
        let pre = NodeId::PreFaderTap(track.id());
        let post = NodeId::PostFaderTap(track.id());
        let instrument = if let Some(fx) = track
            .chain()
            .first()
            .filter(|_| track.kind() == TrackKind::Midi)
        {
            if !fx.plugin_id().is_instrument()
                && !caps
                    .get(&fx.id())
                    .is_some_and(|c| c.role == InstanceRole::Instrument)
            {
                return Err(LowerError::UnsupportedSemantic(
                    "MIDI track event-only effect chain is unsupported",
                ));
            }
            Some(fx.id())
        } else {
            None
        };
        if track.kind() != TrackKind::Bus {
            nodes.push(source);
        }
        nodes.push(mix);
        if track.kind() != TrackKind::Bus {
            sources.push(SourceModel {
                track: track.id(),
                clips: track.clips().to_vec(),
                automation: track.automation().to_vec(),
                kind: track.kind(),
            });
            if let Some(instance) = instrument {
                let instrument_node = NodeId::Instrument(instance);
                nodes.push(instrument_node);
                edges.push(Edge {
                    source,
                    source_port: PortId::Event,
                    destination: instrument_node,
                    destination_port: PortId::Event,
                    tap: Tap::Main,
                    gain_db: 0.0,
                    enabled: true,
                    mute_follows: false,
                    declared_latency_frames: 0,
                    fader_track: None,
                    pre_fader_requested: None,
                });
                edges.push(edge(instrument_node, mix, Tap::Main, 0.0, true, false));
            } else if track.kind() == TrackKind::Midi {
                // Keep the event source (and its clips) but never wire its event
                // stream into an audio mix. Choosing an instrument is a later edit.
                let silence = NodeId::Silence(track.id());
                nodes.push(silence);
                edges.push(edge(silence, mix, Tap::Main, 0.0, true, false));
            } else {
                edges.push(edge(source, mix, Tap::Main, 0.0, true, false));
            }
        }
        track_mix.push(TrackMixModel {
            track: track.id(),
            gain_db: track.volume().get(),
            pan: track.pan().get(),
            muted: track.mute(),
            solo: track.solo(),
            automation: track.automation().to_vec(),
        });
        let mut prior = mix;
        for fx in track.chain() {
            validate_instance(fx, caps)?;
            if Some(fx.id()) == instrument {
                processors.push(processor_model(fx));
                continue;
            }
            let n = NodeId::Processor(fx.id());
            nodes.push(n);
            processors.push(processor_model(fx));
            edges.push(edge(prior, n, Tap::Main, 0.0, true, false));
            prior = n;
        }
        nodes.extend([pre, gp, post]);
        edges.push(edge(prior, pre, Tap::PreFader, 0.0, true, false));
        edges.push(edge(pre, gp, Tap::Main, 0.0, true, false));
        edges.push(edge(
            gp,
            post,
            Tap::PostFader,
            track.volume().get(),
            true,
            track.mute(),
        ));
        edges.push(edge(
            post,
            NodeId::Mix(member_to_bus.get(&track.id()).copied().unwrap_or(master)),
            Tap::Main,
            0.0,
            true,
            track.mute(),
        ));
    }
    for (send_index, send) in project.mixer().sends().iter().enumerate() {
        let port_route = send.source_output.is_some() || send.destination_input.is_some();
        if port_route && admitted_port_sends.is_some_and(|admitted| !admitted.contains(&send_index))
        {
            continue;
        }
        if !tracks.contains_key(&send.source) {
            return Err(LowerError::UnknownTrack(send.source));
        }
        if !tracks.contains_key(&send.destination) {
            return Err(LowerError::UnknownTrack(send.destination));
        }
        let source = send
            .source_output
            .as_ref()
            .map(|p| validate_route_port(p, caps, false))
            .transpose()?;
        if let Some((instance, _)) = source {
            match instance_tracks.get(&instance) {
                None => return Err(LowerError::UnknownInstance(instance)),
                Some(owner) if *owner != send.source => {
                    return Err(LowerError::UnsupportedSemantic(
                        "send source port belongs to another track",
                    ));
                }
                _ => {}
            }
        }
        let destination = send
            .destination_input
            .as_ref()
            .map(|p| validate_route_port(p, caps, true))
            .transpose()?;
        let source_channels = source
            .map(|(instance, bus)| caps[&instance].output_channels[&bus])
            .unwrap_or(2);
        let destination_channels = destination
            .map(|(instance, bus)| caps[&instance].input_channels[&bus])
            .unwrap_or(2);
        if source_channels != destination_channels && admitted_port_sends.is_none() {
            return Err(LowerError::ChannelMismatch {
                source_channels,
                destination_channels,
            });
        }
        if let Some((instance, _)) = destination {
            match instance_tracks.get(&instance) {
                None => return Err(LowerError::UnknownInstance(instance)),
                Some(owner) if *owner != send.destination => {
                    return Err(LowerError::UnsupportedSemantic(
                        "send destination port belongs to another track",
                    ));
                }
                _ => {}
            }
        }
        let src = source
            .map(|(id, port)| {
                (
                    if instrument_instances.contains(&id) {
                        NodeId::Instrument(id)
                    } else {
                        NodeId::Processor(id)
                    },
                    PortId::PluginBus {
                        instance: id,
                        bus: port,
                    },
                )
            })
            .unwrap_or((
                if send.pre_fader {
                    NodeId::PreFaderTap(send.source)
                } else {
                    NodeId::PostFaderTap(send.source)
                },
                PortId::Main,
            ));
        let dst = destination
            .map(|(id, port)| {
                (
                    if instrument_instances.contains(&id) {
                        NodeId::Instrument(id)
                    } else {
                        NodeId::Processor(id)
                    },
                    PortId::PluginBus {
                        instance: id,
                        bus: port,
                    },
                )
            })
            .unwrap_or((NodeId::Mix(send.destination), PortId::Main));
        let input_latency = destination
            .and_then(|(instance, bus)| {
                caps.get(&instance)
                    .and_then(|c| c.input_latency_frames.get(&bus))
                    .copied()
            })
            .unwrap_or(0);
        edges.push(Edge {
            source: src.0,
            source_port: src.1,
            destination: dst.0,
            destination_port: dst.1,
            tap: if send.source_output.is_some() {
                Tap::PluginOutput
            } else if send.pre_fader {
                Tap::PreFader
            } else {
                Tap::PostFader
            },
            gain_db: send.gain.get(),
            enabled: send.enabled,
            mute_follows: send.source_output.is_none() && !send.pre_fader,
            declared_latency_frames: input_latency,
            // Legacy Project plugin-output taps bypass source fader and mute. Keep the
            // persisted pre_fader flag as metadata without applying it to that tap.
            fader_track: None,
            pre_fader_requested: Some(send.pre_fader),
        });
    }
    // The master uses the same explicit pre/post-fader semantics as every other track.
    let master_track = tracks[&master];
    let master_pre = NodeId::PreFaderTap(master);
    let master_gain = NodeId::GainPan(master);
    let master_post = NodeId::PostFaderTap(master);
    let mut prior = NodeId::Mix(master);
    nodes.extend([prior, master_pre, master_gain, master_post]);
    track_mix.push(TrackMixModel {
        track: master,
        gain_db: master_track.volume().get(),
        pan: master_track.pan().get(),
        muted: master_track.mute(),
        solo: master_track.solo(),
        automation: master_track.automation().to_vec(),
    });
    for fx in master_track.chain() {
        validate_instance(fx, caps)?;
        let n = NodeId::Processor(fx.id());
        nodes.push(n);
        processors.push(processor_model(fx));
        edges.push(edge(prior, n, Tap::Main, 0.0, true, false));
        prior = n;
    }
    edges.push(edge(
        prior,
        master_pre,
        Tap::PreFader,
        0.0,
        true,
        master_track.mute(),
    ));
    edges.push(edge(master_pre, master_gain, Tap::Main, 0.0, true, false));
    edges.push(edge(
        master_gain,
        master_post,
        Tap::PostFader,
        master_track.volume().get(),
        true,
        master_track.mute(),
    ));
    edges.push(edge(
        master_post,
        NodeId::Output,
        Tap::Main,
        0.0,
        true,
        master_track.mute(),
    ));
    let unique: HashSet<_> = nodes.iter().copied().collect();
    if unique.len() > capacity.max_nodes {
        return Err(LowerError::NodeCapacity {
            required: unique.len(),
            maximum: capacity.max_nodes,
        });
    }
    if edges.len() > capacity.max_edges {
        return Err(LowerError::EdgeCapacity {
            required: edges.len(),
            maximum: capacity.max_edges,
        });
    }
    detect_cycles(&nodes, &edges)?;
    Ok(GraphIr {
        project_id: project.meta().project_id(),
        tempo_map: project.meta().tempo_map().clone(),
        loop_region: project.loop_region(),
        sample_rate: project.meta().sample_rate(),
        meter_map: project.meta().meter_map().clone(),
        sources,
        processors,
        track_mix,
        nodes,
        edges,
        capacity,
    })
}

/// Evaluate intrinsic processor latency and align all graph inputs in sample frames.
///
/// Every declared output bus uses its explicit latency when present, or the exact instance's
/// persisted report otherwise. The designated main bus determines node latency; auxiliary
/// buses never determine it. Checked `u64` arithmetic rejects overflow without clamping.
pub fn evaluate_latency(
    graph: &GraphIr,
    caps: &HashMap<InstanceId, InstanceCaps>,
) -> Result<LatencyPlan, LowerError> {
    let mut pending = graph.nodes.clone();
    let mut plan = LatencyPlan {
        edge_pdc_frames: vec![0; graph.edges.len()],
        ..LatencyPlan::default()
    };
    let mut done = HashSet::new();
    let mut processors = HashMap::new();
    for p in &graph.processors {
        processors.insert(p.instance, p);
    }
    while !pending.is_empty() {
        let mut progressed = false;
        let mut index = 0;
        while index < pending.len() {
            let node = pending[index];
            let incoming: Vec<_> = graph
                .edges
                .iter()
                .enumerate()
                .filter(|(_, e)| e.destination == node && e.enabled)
                .collect();
            if incoming.iter().any(|(_, e)| !done.contains(&e.source)) {
                index += 1;
                continue;
            }
            let arrivals: Vec<_> = incoming
                .iter()
                .map(|(_, e)| {
                    let source_lag = match e.source_port {
                        PortId::Event => 0,
                        PortId::PluginBus { instance, bus } => plan
                            .output_port_lag_frames
                            .get(&(instance, bus))
                            .copied()
                            .ok_or(LowerError::UnsupportedSemantic(
                                "plugin output bus latency is unknown",
                            ))?,
                        PortId::Main => plan.output_lag_frames.get(&e.source).copied().unwrap_or(0),
                    };
                    source_lag.checked_add(e.declared_latency_frames).ok_or(
                        LowerError::UnsupportedSemantic("edge latency arithmetic overflow"),
                    )
                })
                .collect::<Result<Vec<_>, _>>()?;
            let aligned = arrivals.iter().copied().max().unwrap_or(0);
            plan.input_arrival_frames.insert(node, aligned);
            for (slot, (edge_index, _)) in incoming.iter().enumerate() {
                let pdc = aligned - arrivals[slot];
                if pdc > graph.capacity.max_delay_frames {
                    return Err(LowerError::DelayCapacity {
                        required_frames: pdc,
                        maximum_frames: graph.capacity.max_delay_frames,
                    });
                }
                if plan.edge_pdc_frames.len() <= *edge_index {
                    plan.edge_pdc_frames.resize(graph.edges.len(), 0);
                }
                plan.edge_pdc_frames[*edge_index] = pdc;
            }
            let intrinsic = if let NodeId::Processor(id) | NodeId::Instrument(id) = node {
                let fallback = processors
                    .get(&id)
                    .map(|p| p.reported_latency_frames)
                    .unwrap_or(0);
                let output_caps = caps.get(&id).cloned().unwrap_or_default();
                validate_bus_metadata(id, &output_caps.output_buses, &output_caps.output_channels)?;
                if output_caps
                    .main_output_bus
                    .is_some_and(|bus| !output_caps.output_buses.contains(&bus))
                {
                    return Err(LowerError::UnsupportedSemantic(
                        "inconsistent main output metadata",
                    ));
                }
                let outputs = &output_caps.output_latency_frames;
                let main_latency = if outputs.is_empty() {
                    fallback
                } else {
                    let main_bus =
                        output_caps
                            .main_output_bus
                            .ok_or(LowerError::UnsupportedSemantic(
                                "main output bus identity is missing",
                            ))?;
                    if !output_caps.output_buses.contains(&main_bus) {
                        return Err(LowerError::UnsupportedSemantic(
                            "inconsistent main output metadata",
                        ));
                    }
                    for bus in outputs.keys() {
                        if !output_caps.output_buses.contains(bus) {
                            return Err(LowerError::UnsupportedSemantic(
                                "inconsistent output bus metadata",
                            ));
                        }
                    }
                    outputs.get(&main_bus).copied().unwrap_or(fallback)
                };
                for bus in &output_caps.output_buses {
                    let latency = outputs.get(bus).copied().unwrap_or(fallback);
                    plan.output_port_lag_frames.insert(
                        (id, *bus),
                        aligned
                            .checked_add(latency)
                            .ok_or(LowerError::UnsupportedSemantic(
                                "latency arithmetic overflow",
                            ))?,
                    );
                }
                main_latency
            } else {
                0
            };
            let output = aligned
                .checked_add(intrinsic)
                .ok_or(LowerError::UnsupportedSemantic(
                    "latency arithmetic overflow",
                ))?;
            plan.output_lag_frames.insert(node, output);
            done.insert(node);
            pending.remove(index);
            progressed = true;
        }
        if !progressed {
            return Err(LowerError::Cycle);
        }
    }
    plan.final_output_lag_frames = plan
        .output_lag_frames
        .get(&NodeId::Output)
        .copied()
        .unwrap_or(0);
    Ok(plan)
}

fn edge(
    source: NodeId,
    destination: NodeId,
    tap: Tap,
    gain_db: f64,
    enabled: bool,
    mute_follows: bool,
) -> Edge {
    Edge {
        source,
        source_port: PortId::Main,
        destination,
        destination_port: PortId::Main,
        tap,
        gain_db,
        enabled,
        mute_follows,
        declared_latency_frames: 0,
        fader_track: None,
        pre_fader_requested: None,
    }
}
fn processor_model(x: &EffectInstance) -> ProcessorModel {
    ProcessorModel {
        instance: x.id(),
        plugin_id: x.plugin_id().clone(),
        stable_slot_id: x.stable_slot_id().to_owned(),
        params: x.params().clone(),
        state_ref: x.state_ref().cloned(),
        media_slots: x.media_slots().to_vec(),
        enabled: x.enabled(),
        reported_latency_frames: u64::from(x.latency_samples()),
    }
}
fn validate_instance(
    x: &EffectInstance,
    caps: &HashMap<InstanceId, InstanceCaps>,
) -> Result<(), LowerError> {
    let cap = caps
        .get(&x.id())
        .ok_or(LowerError::UnknownInstance(x.id()))?;
    validate_bus_metadata(x.id(), &cap.input_buses, &cap.input_channels)?;
    validate_bus_metadata(x.id(), &cap.output_buses, &cap.output_channels)?;
    Ok(())
}

fn validate_bus_metadata(
    instance: InstanceId,
    buses: &BTreeSet<u32>,
    channels: &BTreeMap<u32, u16>,
) -> Result<(), LowerError> {
    if buses.len() > 64 || channels.keys().any(|bus| !buses.contains(bus)) {
        return Err(LowerError::UnsupportedSemantic(
            "invalid plugin bus metadata",
        ));
    }
    for bus in buses {
        let count = channels.get(bus).copied().unwrap_or(0);
        if !(1..=64).contains(&count) {
            return Err(LowerError::InvalidChannels {
                instance,
                bus: *bus,
                channels: count,
            });
        }
    }
    Ok(())
}
fn validate_route_port(
    p: &PluginBusPort,
    caps: &HashMap<InstanceId, InstanceCaps>,
    input: bool,
) -> Result<(InstanceId, u32), LowerError> {
    let c = caps
        .get(&p.instance)
        .ok_or(LowerError::UnknownInstance(p.instance))?;
    let buses = if input {
        &c.input_buses
    } else {
        &c.output_buses
    };
    let channels = if input {
        &c.input_channels
    } else {
        &c.output_channels
    };
    if !buses.contains(&p.bus) {
        return Err(LowerError::UnknownPort {
            instance: p.instance,
            bus: p.bus,
            direction: if input { "input" } else { "output" },
        });
    }
    let n = channels.get(&p.bus).copied().unwrap_or(0);
    if !(1..=64).contains(&n) {
        return Err(LowerError::InvalidChannels {
            instance: p.instance,
            bus: p.bus,
            channels: n,
        });
    }
    Ok((p.instance, p.bus))
}
fn detect_cycles(nodes: &[NodeId], edges: &[Edge]) -> Result<(), LowerError> {
    let mut marks = HashMap::<NodeId, u8>::new();
    fn visit(n: NodeId, edges: &[Edge], marks: &mut HashMap<NodeId, u8>) -> bool {
        match marks.get(&n) {
            Some(1) => return false,
            Some(2) => return true,
            _ => {}
        }
        marks.insert(n, 1);
        for e in edges.iter().filter(|e| e.source == n && e.enabled) {
            if !visit(e.destination, edges, marks) {
                return false;
            }
        }
        marks.insert(n, 2);
        true
    }
    for n in nodes {
        if !visit(*n, edges, &mut marks) {
            return Err(LowerError::Cycle);
        }
    }
    Ok(())
}

#[cfg(test)]
mod group_lowering_cost_regression {
    use super::*;
    use float_core::{
        Db, MixerState, PluginBackendKind, PluginId, ProjectId, ProjectMeta, SendRoute,
        TimeSignature, Track, TrackOutputGroup,
    };

    #[test]
    fn many_groups_lower_with_bounded_membership_input_visits() {
        const N: usize = 16;
        let id = |n: usize| TrackId::from_uuid(uuid::Uuid::from_u128(0x10000 + n as u128));
        let master = id(3 * N + 1);
        let fx = EffectInstance::new(
            InstanceId::from_uuid(uuid::Uuid::from_u128(0x22222)),
            PluginId {
                backend: PluginBackendKind::BuiltIn,
                id: "float.eq".into(),
            },
            "eq",
            0,
        );
        let mut tracks = Vec::new();
        let mut groups = Vec::new();
        for n in 0..N {
            for m in 0..2 {
                tracks.push(Track::from_parts(
                    id(2 * n + m),
                    TrackKind::Audio,
                    "source",
                    vec![],
                    if n == 0 && m == 0 {
                        vec![fx.clone()]
                    } else {
                        vec![]
                    },
                    vec![],
                    Default::default(),
                ));
            }
            groups.push(TrackOutputGroup {
                bus: id(2 * N + n),
                members: vec![id(2 * n), id(2 * n + 1)],
                collapsed: n % 2 == 0,
            });
        }
        for n in 0..N {
            tracks.push(Track::new(id(2 * N + n), TrackKind::Bus, "bus"));
        }
        tracks.push(Track::new(id(3 * N), TrackKind::Audio, "ungrouped"));
        tracks.push(Track::new(master, TrackKind::Master, "master"));
        let meta = ProjectMeta::new(
            1,
            ProjectId::from_uuid(uuid::Uuid::from_u128(0x999)),
            48_000,
            float_core::TempoMap::constant(48_000, 120.0).unwrap(),
            TimeSignature::new(4, 4).unwrap(),
        )
        .unwrap();
        let send = SendRoute {
            source: id(0),
            destination: id(2 * N + 1),
            gain: Db::new(-6.0).unwrap(),
            enabled: true,
            pre_fader: true,
            source_output: None,
            destination_input: None,
        };
        let project = Project::new(
            meta,
            tracks,
            MixerState::with_sends(Some(master), vec![send]),
            vec![],
        )
        .unwrap()
        .with_track_groups(groups)
        .unwrap();
        project.validate().unwrap();
        GROUP_INPUT_VISITS.with(|v| v.set(0));
        let graph = lower_project(
            &project,
            &HashMap::from([(fx.id(), InstanceCaps::default())]),
            Capacity {
                max_nodes: 1024,
                max_edges: 1024,
                max_delay_frames: 65_536,
                sample_format: SampleFormat::PlanarF32,
            },
        )
        .unwrap();
        let visits = GROUP_INPUT_VISITS.with(|v| v.get());
        let mut nodes = vec![NodeId::Output];
        let mut edges = Vec::new();
        for n in 0..=3 * N {
            let t = id(n);
            let mix = NodeId::Mix(t);
            let pre = NodeId::PreFaderTap(t);
            let gp = NodeId::GainPan(t);
            let post = NodeId::PostFaderTap(t);
            if n < 2 * N || n == 3 * N {
                nodes.push(NodeId::Source(t));
                edges.push(edge(NodeId::Source(t), mix, Tap::Main, 0.0, true, false));
            }
            nodes.push(mix);
            let prior = if n == 0 {
                let processor = NodeId::Processor(fx.id());
                nodes.push(processor);
                edges.push(edge(mix, processor, Tap::Main, 0.0, true, false));
                processor
            } else {
                mix
            };
            nodes.extend([pre, gp, post]);
            edges.extend([
                edge(prior, pre, Tap::PreFader, 0.0, true, false),
                edge(pre, gp, Tap::Main, 0.0, true, false),
                edge(gp, post, Tap::PostFader, 0.0, true, false),
                edge(
                    post,
                    NodeId::Mix(if n < 2 * N { id(2 * N + n / 2) } else { master }),
                    Tap::Main,
                    0.0,
                    true,
                    false,
                ),
            ]);
        }
        let mut send_edge = edge(
            NodeId::PreFaderTap(id(0)),
            NodeId::Mix(id(2 * N + 1)),
            Tap::PreFader,
            -6.0,
            true,
            false,
        );
        send_edge.pre_fader_requested = Some(true);
        edges.push(send_edge);
        let mix = NodeId::Mix(master);
        let pre = NodeId::PreFaderTap(master);
        let gp = NodeId::GainPan(master);
        let post = NodeId::PostFaderTap(master);
        nodes.extend([mix, pre, gp, post]);
        edges.extend([
            edge(mix, pre, Tap::PreFader, 0.0, true, false),
            edge(pre, gp, Tap::Main, 0.0, true, false),
            edge(gp, post, Tap::PostFader, 0.0, true, false),
            edge(post, NodeId::Output, Tap::Main, 0.0, true, false),
        ]);
        assert_eq!(graph.nodes, nodes);
        assert_eq!(graph.edges, edges);
        assert_eq!(
            graph.track_mix.iter().map(|t| t.track).collect::<Vec<_>>(),
            (0..=3 * N + 1).map(id).collect::<Vec<_>>()
        );
        assert_eq!(graph.sources.len(), 2 * N + 1);
        assert_eq!(graph.processors, vec![processor_model(&fx)]);
        assert_eq!(graph.sample_rate, 48_000);
        println!("membership input visits: {visits}");
        assert!(visits <= N * 3, "membership input visits: {visits}");
    }
}
