use std::collections::HashMap;

use float_core::{
    BeatTick, EffectInstance, InstanceId, MediaAsset, MediaId, MediaStorageMode, MixerState,
    PluginBackendKind, PluginBusPort, PluginId, Project, ProjectId, ProjectMeta, SampleTime,
    SendRoute, TempoMap, TempoSegment, TimeSignature, Track, TrackId, TrackKind,
};
use semantic_graph_ir_harness::semantic_graph_ir::{
    Capacity, InstanceCaps, NodeId, SampleFormat, evaluate_latency, lower_project,
};

fn project() -> Project {
    let id = |n| uuid::Uuid::from_u128(n);
    let meta = ProjectMeta::new(
        1,
        ProjectId::from_uuid(id(1)),
        48_000,
        TempoMap::new(
            48_000,
            vec![TempoSegment::new(BeatTick::ZERO, SampleTime::ZERO, 120.0).unwrap()],
        )
        .unwrap(),
        TimeSignature::new(4, 4).unwrap(),
    )
    .unwrap();
    Project::new(
        meta,
        vec![
            Track::new(TrackId::from_uuid(id(2)), TrackKind::Audio, "source"),
            Track::new(TrackId::from_uuid(id(3)), TrackKind::Master, "master"),
        ],
        MixerState::new(Some(TrackId::from_uuid(id(3)))),
        vec![],
    )
    .unwrap()
}

fn effect(id: u128, latency: u32) -> EffectInstance {
    let mut fx = EffectInstance::new(
        InstanceId::from_uuid(uuid::Uuid::from_u128(id)),
        PluginId {
            backend: PluginBackendKind::BuiltIn,
            id: "float.eq".into(),
        },
        format!("slot-{id}"),
        latency,
    );
    fx.set_param("wet".into(), 0.5);
    fx
}

fn routed_project() -> (Project, HashMap<InstanceId, InstanceCaps>) {
    let id = |n| uuid::Uuid::from_u128(n);
    let a = TrackId::from_uuid(id(10));
    let b = TrackId::from_uuid(id(11));
    let c = TrackId::from_uuid(id(12));
    let bus = TrackId::from_uuid(id(13));
    let master = TrackId::from_uuid(id(14));
    let fa = effect(20, 128);
    let fc = effect(21, 32);
    let fb = effect(22, 64);
    let fm = effect(23, 256);
    let fc_id = fc.id();
    let fb_id = fb.id();
    let mut caps = HashMap::new();
    for fx in [&fa, &fc, &fb, &fm] {
        caps.insert(fx.id(), InstanceCaps::default());
    }
    caps.get_mut(&fc.id()).unwrap().output_buses.insert(0);
    caps.get_mut(&fc.id()).unwrap().output_channels.insert(0, 2);
    caps.get_mut(&fc.id()).unwrap().main_output_bus = Some(0);
    caps.get_mut(&fc.id())
        .unwrap()
        .output_latency_frames
        .insert(0, 32);
    caps.get_mut(&fb.id()).unwrap().input_buses.insert(1);
    caps.get_mut(&fb.id()).unwrap().input_channels.insert(1, 2);
    let tracks = vec![
        Track::from_parts(
            a,
            TrackKind::Audio,
            "A",
            vec![],
            vec![fa],
            vec![],
            Default::default(),
        ),
        Track::new(b, TrackKind::Audio, "B"),
        Track::from_parts(
            c,
            TrackKind::Audio,
            "C",
            vec![],
            vec![fc],
            vec![],
            Default::default(),
        ),
        Track::from_parts(
            bus,
            TrackKind::Bus,
            "Bus",
            vec![],
            vec![fb],
            vec![],
            Default::default(),
        ),
        Track::from_parts(
            master,
            TrackKind::Master,
            "Master",
            vec![],
            vec![fm],
            vec![],
            Default::default(),
        ),
    ];
    let sends = vec![
        SendRoute {
            source: a,
            destination: bus,
            gain: float_core::Db::new(-6.0).unwrap(),
            enabled: true,
            pre_fader: false,
            source_output: None,
            destination_input: None,
        },
        SendRoute {
            source: c,
            destination: bus,
            gain: float_core::Db::UNITY,
            enabled: true,
            pre_fader: true,
            source_output: Some(PluginBusPort {
                instance: fc_id,
                bus: 0,
            }),
            destination_input: Some(PluginBusPort {
                instance: fb_id,
                bus: 1,
            }),
        },
        SendRoute {
            source: c,
            destination: bus,
            gain: float_core::Db::new(-3.0).unwrap(),
            enabled: true,
            pre_fader: false,
            source_output: Some(PluginBusPort {
                instance: fc_id,
                bus: 0,
            }),
            destination_input: None,
        },
    ];
    let meta = ProjectMeta::new(
        1,
        ProjectId::from_uuid(id(1)),
        48_000,
        TempoMap::new(
            48_000,
            vec![TempoSegment::new(BeatTick::ZERO, SampleTime::ZERO, 120.0).unwrap()],
        )
        .unwrap(),
        TimeSignature::new(4, 4).unwrap(),
    )
    .unwrap();
    (
        Project::new(
            meta,
            tracks,
            MixerState::with_sends(Some(master), sends),
            vec![],
        )
        .unwrap(),
        caps,
    )
}

#[test]
fn lowers_real_core_project_to_explicit_output() {
    let graph = lower_project(
        &project(),
        &HashMap::new(),
        Capacity {
            max_nodes: 12,
            max_edges: 12,
            max_delay_frames: 65_536,
            sample_format: SampleFormat::PlanarF32,
        },
    )
    .unwrap();
    assert!(graph.nodes.contains(&NodeId::Output));
    assert!(
        graph
            .nodes
            .contains(&NodeId::Source(TrackId::from_uuid(uuid::Uuid::from_u128(
                2
            ))))
    );
}

#[test]
fn preserves_plugin_instances_and_reference_pdc_arrivals() {
    let (project, caps) = routed_project();
    let graph = lower_project(
        &project,
        &caps,
        Capacity {
            max_nodes: 32,
            max_edges: 32,
            max_delay_frames: 65_536,
            sample_format: SampleFormat::PlanarF32,
        },
    )
    .unwrap();
    assert_eq!(
        graph
            .processors
            .iter()
            .filter(|p| p.plugin_id.id == "float.eq")
            .count(),
        4
    );
    assert!(
        graph
            .processors
            .iter()
            .all(|p| p.params.get("wet") == Some(&0.5))
    );
    let latency = evaluate_latency(&graph, &caps).unwrap();
    let bus_fx = InstanceId::from_uuid(uuid::Uuid::from_u128(22));
    let master_fx = InstanceId::from_uuid(uuid::Uuid::from_u128(23));
    assert_eq!(
        latency.input_arrival_frames[&NodeId::Processor(bus_fx)],
        128
    );
    assert_eq!(latency.output_lag_frames[&NodeId::Processor(bus_fx)], 192);
    assert_eq!(
        latency.input_arrival_frames[&NodeId::Processor(master_fx)],
        192
    );
    assert_eq!(latency.final_output_lag_frames, 448);
    let mut bus_sidechain_pdc = Vec::new();
    let mut direct_pdc = Vec::new();
    let mut short_direct = Vec::new();
    for (index, e) in graph.edges.iter().enumerate() {
        if e.destination == NodeId::Processor(bus_fx)
            && e.source == NodeId::Processor(InstanceId::from_uuid(uuid::Uuid::from_u128(21)))
        {
            bus_sidechain_pdc.push(latency.edge_pdc_frames[index]);
        }
        if e.destination == NodeId::Mix(TrackId::from_uuid(uuid::Uuid::from_u128(14)))
            && e.source == NodeId::PostFaderTap(TrackId::from_uuid(uuid::Uuid::from_u128(10)))
        {
            direct_pdc.push(latency.edge_pdc_frames[index]);
        }
        if e.destination == NodeId::Mix(TrackId::from_uuid(uuid::Uuid::from_u128(14)))
            && e.source == NodeId::PostFaderTap(TrackId::from_uuid(uuid::Uuid::from_u128(11)))
        {
            short_direct.push(latency.edge_pdc_frames[index]);
        }
    }
    assert_eq!(bus_sidechain_pdc, [96]);
    assert_eq!(direct_pdc, [64]);
    assert_eq!(short_direct, [192]);
    let sidechain = graph
        .edges
        .iter()
        .find(|e| {
            e.destination == NodeId::Processor(bus_fx)
                && e.source == NodeId::Processor(InstanceId::from_uuid(uuid::Uuid::from_u128(21)))
        })
        .unwrap();
    assert_eq!(
        sidechain.destination_port,
        semantic_graph_ir_harness::semantic_graph_ir::PortId::PluginBus {
            instance: bus_fx,
            bus: 1
        }
    );
    let send = graph
        .edges
        .iter()
        .find(|e| {
            e.source == NodeId::PostFaderTap(TrackId::from_uuid(uuid::Uuid::from_u128(10)))
                && e.destination == NodeId::Mix(TrackId::from_uuid(uuid::Uuid::from_u128(13)))
        })
        .unwrap();
    assert_eq!(send.gain_db, -6.0);
    assert!(send.enabled && send.mute_follows);
    let post_fader_plugin_send = graph
        .edges
        .iter()
        .find(|e| {
            e.source == NodeId::Processor(InstanceId::from_uuid(uuid::Uuid::from_u128(21)))
                && e.destination == NodeId::Mix(TrackId::from_uuid(uuid::Uuid::from_u128(13)))
                && e.gain_db == -3.0
        })
        .unwrap();
    assert_eq!(post_fader_plugin_send.fader_track, None);
    assert_eq!(post_fader_plugin_send.pre_fader_requested, Some(false));
    let positions = [
        graph
            .edges
            .iter()
            .position(|e| {
                e.source == NodeId::PostFaderTap(TrackId::from_uuid(uuid::Uuid::from_u128(10)))
                    && e.destination == NodeId::Mix(TrackId::from_uuid(uuid::Uuid::from_u128(13)))
            })
            .unwrap(),
        graph
            .edges
            .iter()
            .position(|e| {
                e.source == NodeId::Processor(InstanceId::from_uuid(uuid::Uuid::from_u128(21)))
                    && e.destination == NodeId::Processor(bus_fx)
                    && e.destination_port
                        == semantic_graph_ir_harness::semantic_graph_ir::PortId::PluginBus {
                            instance: bus_fx,
                            bus: 1,
                        }
            })
            .unwrap(),
        graph
            .edges
            .iter()
            .position(|e| {
                e.source == NodeId::Processor(InstanceId::from_uuid(uuid::Uuid::from_u128(21)))
                    && e.destination == NodeId::Mix(TrackId::from_uuid(uuid::Uuid::from_u128(13)))
                    && e.gain_db == -3.0
            })
            .unwrap(),
    ];
    assert!(positions[0] < positions[1] && positions[1] < positions[2]);
}

#[test]
fn rejects_exact_and_over_capacity_without_clamping() {
    let (project, caps) = routed_project();
    let graph = lower_project(
        &project,
        &caps,
        Capacity {
            max_nodes: 32,
            max_edges: 32,
            max_delay_frames: 65_536,
            sample_format: SampleFormat::PlanarF32,
        },
    )
    .unwrap();
    let exact = Capacity {
        max_nodes: graph
            .nodes
            .iter()
            .copied()
            .collect::<std::collections::HashSet<_>>()
            .len(),
        max_edges: graph.edges.len(),
        max_delay_frames: 192,
        sample_format: SampleFormat::PlanarF32,
    };
    assert!(lower_project(&project, &caps, exact).is_ok());
    let edge_error = lower_project(
        &project,
        &caps,
        Capacity {
            max_nodes: 32,
            max_edges: graph.edges.len() - 1,
            max_delay_frames: 65_536,
            sample_format: SampleFormat::PlanarF32,
        },
    )
    .unwrap_err();
    assert!(matches!(
        edge_error,
        semantic_graph_ir_harness::semantic_graph_ir::LowerError::EdgeCapacity { .. }
    ));
    let node_error = lower_project(
        &project,
        &caps,
        Capacity {
            max_nodes: exact.max_nodes - 1,
            ..exact
        },
    )
    .unwrap_err();
    assert!(matches!(
        node_error,
        semantic_graph_ir_harness::semantic_graph_ir::LowerError::NodeCapacity { .. }
    ));
    let delay_error = evaluate_latency(
        &semantic_graph_ir_harness::semantic_graph_ir::GraphIr {
            capacity: Capacity {
                max_delay_frames: 191,
                ..graph.capacity
            },
            ..graph.clone()
        },
        &caps,
    );
    assert!(matches!(
        delay_error,
        Err(
            semantic_graph_ir_harness::semantic_graph_ir::LowerError::DelayCapacity {
                required_frames: 192,
                ..
            }
        )
    ));
}

#[test]
fn rejects_overflow_and_more_than_sixty_four_declared_buses() {
    use semantic_graph_ir_harness::semantic_graph_ir::LowerError;
    let (project, mut caps) = routed_project();
    let source = InstanceId::from_uuid(uuid::Uuid::from_u128(21));
    let destination = InstanceId::from_uuid(uuid::Uuid::from_u128(22));
    let source_caps = caps.get_mut(&source).unwrap();
    for bus in 100..165 {
        source_caps.output_buses.insert(bus);
        source_caps.output_channels.insert(bus, 2);
    }
    assert!(matches!(
        lower_project(
            &project,
            &caps,
            Capacity {
                max_nodes: 32,
                max_edges: 32,
                max_delay_frames: 65_536,
                sample_format: SampleFormat::PlanarF32
            }
        ),
        Err(LowerError::UnsupportedSemantic(
            "invalid plugin bus metadata"
        ))
    ));

    let (project, mut caps) = routed_project();
    caps.get_mut(&source).unwrap().output_channels.insert(0, 65);
    assert!(matches!(
        lower_project(
            &project,
            &caps,
            Capacity {
                max_nodes: 32,
                max_edges: 32,
                max_delay_frames: 65_536,
                sample_format: SampleFormat::PlanarF32
            }
        ),
        Err(LowerError::InvalidChannels { channels: 65, .. })
    ));

    let (project, mut caps) = routed_project();
    let source_caps = caps.get_mut(&source).unwrap();
    source_caps.output_latency_frames.insert(0, u64::MAX);
    source_caps.main_output_bus = Some(0);
    caps.get_mut(&destination)
        .unwrap()
        .input_latency_frames
        .insert(1, 1);
    let graph = lower_project(
        &project,
        &caps,
        Capacity {
            max_nodes: 32,
            max_edges: 32,
            max_delay_frames: u64::MAX,
            sample_format: SampleFormat::PlanarF32,
        },
    )
    .unwrap();
    assert!(matches!(
        evaluate_latency(&graph, &caps),
        Err(LowerError::UnsupportedSemantic(
            "edge latency arithmetic overflow"
        ))
    ));

    let (project, mut caps) = routed_project();
    let bus_fx = InstanceId::from_uuid(uuid::Uuid::from_u128(22));
    let bus_caps = caps.get_mut(&bus_fx).unwrap();
    bus_caps.output_buses.insert(0);
    bus_caps.output_channels.insert(0, 2);
    bus_caps.output_latency_frames.insert(0, u64::MAX);
    bus_caps.main_output_bus = Some(0);
    let graph = lower_project(
        &project,
        &caps,
        Capacity {
            max_nodes: 32,
            max_edges: 32,
            max_delay_frames: u64::MAX,
            sample_format: SampleFormat::PlanarF32,
        },
    )
    .unwrap();
    assert!(matches!(
        evaluate_latency(&graph, &caps),
        Err(LowerError::UnsupportedSemantic(
            "latency arithmetic overflow"
        ))
    ));
}

#[test]
fn rejects_unknown_ports_invalid_layouts_unsupported_formats_and_cycles() {
    let (project, mut caps) = routed_project();
    let bus_fx = InstanceId::from_uuid(uuid::Uuid::from_u128(22));
    caps.get_mut(&bus_fx).unwrap().input_buses.remove(&1);
    caps.get_mut(&bus_fx).unwrap().input_channels.remove(&1);
    assert!(matches!(
        lower_project(
            &project,
            &caps,
            Capacity {
                max_nodes: 32,
                max_edges: 32,
                max_delay_frames: 65_536,
                sample_format: SampleFormat::PlanarF32
            }
        ),
        Err(semantic_graph_ir_harness::semantic_graph_ir::LowerError::UnknownPort { .. })
    ));
    caps.get_mut(&bus_fx).unwrap().input_buses.insert(1);
    caps.get_mut(&bus_fx).unwrap().input_channels.insert(1, 0);
    assert!(matches!(
        lower_project(
            &project,
            &caps,
            Capacity {
                max_nodes: 32,
                max_edges: 32,
                max_delay_frames: 65_536,
                sample_format: SampleFormat::PlanarF32
            }
        ),
        Err(
            semantic_graph_ir_harness::semantic_graph_ir::LowerError::InvalidChannels {
                channels: 0,
                ..
            }
        )
    ));
    caps.get_mut(&bus_fx).unwrap().input_channels.insert(1, 2);
    assert!(matches!(
        lower_project(
            &project,
            &caps,
            Capacity {
                max_nodes: 32,
                max_edges: 32,
                max_delay_frames: 65_536,
                sample_format: SampleFormat::Unsupported(7)
            }
        ),
        Err(semantic_graph_ir_harness::semantic_graph_ir::LowerError::UnsupportedSampleFormat(7))
    ));
    let unknown = InstanceId::from_uuid(uuid::Uuid::from_u128(99));
    caps.insert(
        unknown,
        InstanceCaps {
            output_buses: [0].into_iter().collect(),
            output_channels: [(0, 2)].into_iter().collect(),
            ..InstanceCaps::default()
        },
    );
    let mut unknown_sends = project.mixer().sends().to_vec();
    unknown_sends[1].source_output = Some(PluginBusPort {
        instance: unknown,
        bus: 0,
    });
    let bad_endpoint = Project::new(
        project.meta().clone(),
        project.tracks().to_vec(),
        MixerState::with_sends(project.mixer().master_track(), unknown_sends),
        project.pool().to_vec(),
    )
    .unwrap();
    assert!(
        matches!(lower_project(&bad_endpoint, &caps, Capacity { max_nodes: 64, max_edges: 64, max_delay_frames: 65_536, sample_format: SampleFormat::PlanarF32 }), Err(semantic_graph_ir_harness::semantic_graph_ir::LowerError::UnknownInstance(instance)) if instance == unknown)
    );
    let mut sends = project.mixer().sends().to_vec();
    sends.push(SendRoute {
        source: TrackId::from_uuid(uuid::Uuid::from_u128(13)),
        destination: TrackId::from_uuid(uuid::Uuid::from_u128(10)),
        gain: float_core::Db::UNITY,
        enabled: true,
        pre_fader: false,
        source_output: None,
        destination_input: None,
    });
    let cyclic = Project::new(
        project.meta().clone(),
        project.tracks().to_vec(),
        MixerState::with_sends(project.mixer().master_track(), sends.clone()),
        project.pool().to_vec(),
    )
    .unwrap();
    assert!(matches!(
        lower_project(
            &cyclic,
            &caps,
            Capacity {
                max_nodes: 64,
                max_edges: 64,
                max_delay_frames: 65_536,
                sample_format: SampleFormat::PlanarF32
            }
        ),
        Err(semantic_graph_ir_harness::semantic_graph_ir::LowerError::Cycle)
    ));

    let mut inactive_cycle_sends = sends;
    inactive_cycle_sends.last_mut().unwrap().enabled = false;
    let inactive_cycle = Project::new(
        project.meta().clone(),
        project.tracks().to_vec(),
        MixerState::with_sends(project.mixer().master_track(), inactive_cycle_sends),
        project.pool().to_vec(),
    )
    .unwrap();
    assert!(
        lower_project(
            &inactive_cycle,
            &caps,
            Capacity {
                max_nodes: 64,
                max_edges: 64,
                max_delay_frames: 65_536,
                sample_format: SampleFormat::PlanarF32
            }
        )
        .is_ok()
    );
}

#[test]
fn preserves_legacy_mute_and_plugin_output_send_semantics_explicitly() {
    let (project, caps) = routed_project();
    let mut source_track = project.tracks()[2].clone();
    source_track.set_mute(true);
    let mut tracks = project.tracks().to_vec();
    tracks[2] = source_track;
    let mut sends = project.mixer().sends().to_vec();
    sends.push(SendRoute {
        source: TrackId::from_uuid(uuid::Uuid::from_u128(12)),
        destination: TrackId::from_uuid(uuid::Uuid::from_u128(13)),
        gain: float_core::Db::UNITY,
        enabled: true,
        pre_fader: true,
        source_output: None,
        destination_input: None,
    });
    let muted = Project::new(
        project.meta().clone(),
        tracks,
        MixerState::with_sends(project.mixer().master_track(), sends),
        project.pool().to_vec(),
    )
    .unwrap();
    let graph = lower_project(
        &muted,
        &caps,
        Capacity {
            max_nodes: 32,
            max_edges: 32,
            max_delay_frames: 65_536,
            sample_format: SampleFormat::PlanarF32,
        },
    )
    .unwrap();
    let ordinary_pre = graph
        .edges
        .iter()
        .find(|e| {
            e.source == NodeId::PreFaderTap(TrackId::from_uuid(uuid::Uuid::from_u128(12)))
                && e.destination == NodeId::Mix(TrackId::from_uuid(uuid::Uuid::from_u128(13)))
        })
        .unwrap();
    assert!(
        !ordinary_pre.mute_follows,
        "legacy ordinary pre-fader sends bypass source mute"
    );
    let plugin_post = graph
        .edges
        .iter()
        .find(|e| {
            e.source == NodeId::Processor(InstanceId::from_uuid(uuid::Uuid::from_u128(21)))
                && e.destination == NodeId::Mix(TrackId::from_uuid(uuid::Uuid::from_u128(13)))
                && e.gain_db == -3.0
        })
        .unwrap();
    assert_eq!(
        plugin_post.tap,
        semantic_graph_ir_harness::semantic_graph_ir::Tap::PluginOutput
    );
    assert!(
        !plugin_post.mute_follows,
        "legacy plugin output taps bypass source mute"
    );
    assert_eq!(
        plugin_post.fader_track, None,
        "legacy plugin output tap bypasses source fader regardless of pre_fader metadata"
    );
    assert_eq!(plugin_post.pre_fader_requested, Some(false));
    let plugin_pre = graph
        .edges
        .iter()
        .find(|e| {
            e.source == NodeId::Processor(InstanceId::from_uuid(uuid::Uuid::from_u128(21)))
                && e.destination
                    == NodeId::Processor(InstanceId::from_uuid(uuid::Uuid::from_u128(22)))
                && e.tap == semantic_graph_ir_harness::semantic_graph_ir::Tap::PluginOutput
        })
        .unwrap();
    assert_eq!(plugin_pre.pre_fader_requested, Some(true));
    assert!(!plugin_pre.mute_follows);
    assert_eq!(plugin_pre.fader_track, None);
}

#[test]
fn retains_transport_sample_rate_and_meter_map() {
    let p = project();
    let graph = lower_project(
        &p,
        &HashMap::new(),
        Capacity {
            max_nodes: 12,
            max_edges: 12,
            max_delay_frames: 65_536,
            sample_format: SampleFormat::PlanarF32,
        },
    )
    .unwrap();
    assert_eq!(graph.sample_rate, 48_000);
    assert_eq!(graph.meter_map, p.meta().meter_map().clone());
    assert_eq!(graph.tempo_map, p.meta().tempo_map().clone());
    assert_eq!(graph.loop_region, p.loop_region());
}

#[test]
fn uses_declared_main_bus_latency_and_ignores_disabled_edges() {
    let (p, mut caps) = routed_project();
    let fx = InstanceId::from_uuid(uuid::Uuid::from_u128(21));
    let c = caps.get_mut(&fx).unwrap();
    c.output_buses.extend([7, 9]);
    c.output_channels.extend([(7, 2), (9, 2)]);
    c.output_latency_frames.extend([(7, 32), (9, 200)]);
    c.main_output_bus = Some(7);
    let graph = lower_project(
        &p,
        &caps,
        Capacity {
            max_nodes: 32,
            max_edges: 32,
            max_delay_frames: 65_536,
            sample_format: SampleFormat::PlanarF32,
        },
    )
    .unwrap();
    let plan = evaluate_latency(&graph, &caps).unwrap();
    assert_eq!(plan.output_lag_frames[&NodeId::Processor(fx)], 32);
    assert_eq!(plan.output_port_lag_frames[&(fx, 7)], 32);
    assert_eq!(plan.output_port_lag_frames[&(fx, 9)], 200);
    assert_eq!(plan.final_output_lag_frames, 448);
    let mut aux_changed = caps.clone();
    aux_changed
        .get_mut(&fx)
        .unwrap()
        .output_latency_frames
        .insert(9, 900);
    let plan_aux_changed = evaluate_latency(&graph, &aux_changed).unwrap();
    assert_eq!(
        plan.final_output_lag_frames,
        plan_aux_changed.final_output_lag_frames
    );

    let mut sends = p.mixer().sends().to_vec();
    sends.push(SendRoute {
        source: TrackId::from_uuid(uuid::Uuid::from_u128(12)),
        destination: TrackId::from_uuid(uuid::Uuid::from_u128(13)),
        gain: float_core::Db::UNITY,
        enabled: false,
        pre_fader: true,
        source_output: Some(PluginBusPort {
            instance: fx,
            bus: 0,
        }),
        destination_input: Some(PluginBusPort {
            instance: InstanceId::from_uuid(uuid::Uuid::from_u128(22)),
            bus: 2,
        }),
    });
    let bus_instance = InstanceId::from_uuid(uuid::Uuid::from_u128(22));
    caps.get_mut(&bus_instance).unwrap().input_buses.insert(2);
    caps.get_mut(&bus_instance)
        .unwrap()
        .input_channels
        .insert(2, 2);
    caps.get_mut(&bus_instance)
        .unwrap()
        .input_latency_frames
        .insert(2, 500);
    let no_disabled_route = Project::new(
        p.meta().clone(),
        p.tracks().to_vec(),
        MixerState::with_sends(p.mixer().master_track(), sends),
        p.pool().to_vec(),
    )
    .unwrap();
    let graph_without = lower_project(&no_disabled_route, &caps, graph.capacity).unwrap();
    let plan_without = evaluate_latency(&graph_without, &caps).unwrap();
    assert_eq!(
        plan.final_output_lag_frames,
        plan_without.final_output_lag_frames
    );
    assert_eq!(
        plan.input_arrival_frames
            [&NodeId::Processor(InstanceId::from_uuid(uuid::Uuid::from_u128(22)))],
        plan_without.input_arrival_frames
            [&NodeId::Processor(InstanceId::from_uuid(uuid::Uuid::from_u128(22)))]
    );
}

#[test]
fn rejects_plugin_route_channel_shape_mismatch() {
    let (p, mut caps) = routed_project();
    let bus_fx = InstanceId::from_uuid(uuid::Uuid::from_u128(22));
    caps.get_mut(&bus_fx).unwrap().input_channels.insert(1, 1);
    assert!(matches!(
        lower_project(
            &p,
            &caps,
            Capacity {
                max_nodes: 32,
                max_edges: 32,
                max_delay_frames: 65_536,
                sample_format: SampleFormat::PlanarF32
            }
        ),
        Err(
            semantic_graph_ir_harness::semantic_graph_ir::LowerError::ChannelMismatch {
                source_channels: 2,
                destination_channels: 1
            }
        )
    ));
    let (p, mut caps) = routed_project();
    let source_fx = InstanceId::from_uuid(uuid::Uuid::from_u128(21));
    caps.get_mut(&source_fx)
        .unwrap()
        .output_channels
        .insert(0, 1);
    assert!(matches!(
        lower_project(
            &p,
            &caps,
            Capacity {
                max_nodes: 32,
                max_edges: 32,
                max_delay_frames: 65_536,
                sample_format: SampleFormat::PlanarF32
            }
        ),
        Err(
            semantic_graph_ir_harness::semantic_graph_ir::LowerError::ChannelMismatch {
                source_channels: 1,
                destination_channels: 2
            }
        )
    ));
}

#[test]
fn lowers_midi_clip_through_instrument_event_and_audio_ports() {
    use float_core::{
        Clip, ClipContent, ClipExtent, ClipFades, ClipId, ClipPlacement, MidiClipContent, Note,
    };
    let id = |n| uuid::Uuid::from_u128(n);
    let midi_track = TrackId::from_uuid(id(50));
    let master = TrackId::from_uuid(id(51));
    let mut instrument = EffectInstance::new(
        InstanceId::from_uuid(id(52)),
        PluginId {
            backend: PluginBackendKind::BuiltIn,
            id: "float.synth".into(),
        },
        "instrument-slot",
        48,
    );
    instrument.set_param("gain".into(), 0.75);
    let media_id = MediaId::from_uuid(id(55));
    let mut instrument_json = serde_json::to_value(&instrument).unwrap();
    instrument_json["state_ref"] = serde_json::json!({ "hash": "a".repeat(64) });
    instrument_json["media_slots"] = serde_json::json!([media_id.as_uuid().to_string()]);
    instrument_json["enabled"] = serde_json::json!(false);
    instrument = serde_json::from_value(instrument_json).unwrap();
    let midi_clip = Clip::new(
        ClipId::from_uuid(id(53)),
        ClipPlacement::Musical {
            start: BeatTick::ZERO,
        },
        ClipExtent::Musical {
            len: BeatTick::new(960).unwrap(),
        },
        ClipContent::Midi(MidiClipContent {
            notes: vec![Note::new(
                BeatTick::ZERO,
                BeatTick::new(480).unwrap(),
                60,
                100,
            )],
            events: vec![],
            local_start: BeatTick::ZERO,
            local_len: BeatTick::new(960).unwrap(),
        }),
        ClipFades::default(),
        float_core::Db::UNITY,
    )
    .unwrap();
    let meta = ProjectMeta::new(
        1,
        ProjectId::from_uuid(id(54)),
        48_000,
        TempoMap::new(
            48_000,
            vec![TempoSegment::new(BeatTick::ZERO, SampleTime::ZERO, 120.0).unwrap()],
        )
        .unwrap(),
        TimeSignature::new(4, 4).unwrap(),
    )
    .unwrap();
    let p = Project::new(
        meta,
        vec![
            Track::from_parts(
                midi_track,
                TrackKind::Midi,
                "midi",
                vec![midi_clip],
                vec![instrument.clone()],
                vec![],
                Default::default(),
            ),
            Track::new(master, TrackKind::Master, "master"),
        ],
        MixerState::new(Some(master)),
        vec![MediaAsset::new(
            media_id,
            None,
            "proxy",
            "b".repeat(64),
            MediaStorageMode::CopiedOriginal,
        )],
    )
    .unwrap();
    let graph = lower_project(
        &p,
        &[(instrument.id(), InstanceCaps::default())]
            .into_iter()
            .collect(),
        Capacity {
            max_nodes: 12,
            max_edges: 12,
            max_delay_frames: 65_536,
            sample_format: SampleFormat::PlanarF32,
        },
    )
    .unwrap();
    let event = graph
        .edges
        .iter()
        .find(|e| {
            e.source == NodeId::Source(midi_track)
                && e.destination == NodeId::Instrument(instrument.id())
        })
        .unwrap();
    assert_eq!(
        event.source_port,
        semantic_graph_ir_harness::semantic_graph_ir::PortId::Event
    );
    assert_eq!(
        event.destination_port,
        semantic_graph_ir_harness::semantic_graph_ir::PortId::Event
    );
    assert!(
        graph
            .edges
            .iter()
            .any(|e| e.source == NodeId::Instrument(instrument.id())
                && e.destination == NodeId::Mix(midi_track))
    );
    assert_eq!(
        graph
            .sources
            .iter()
            .find(|s| s.track == midi_track)
            .unwrap()
            .clips
            .len(),
        1
    );
    let retained = graph
        .processors
        .iter()
        .find(|model| model.instance == instrument.id())
        .expect("MIDI instrument must retain its complete processor model");
    assert_eq!(retained.plugin_id.id, "float.synth");
    assert_eq!(retained.stable_slot_id, "instrument-slot");
    assert_eq!(retained.params, instrument.params().clone());
    assert_eq!(retained.state_ref, instrument.state_ref().cloned());
    assert_eq!(retained.media_slots, instrument.media_slots().to_vec());
    assert_eq!(retained.enabled, instrument.enabled());
    assert_eq!(retained.reported_latency_frames, 48);
    let latency = evaluate_latency(&graph, &HashMap::new()).unwrap();
    assert_eq!(
        latency.output_lag_frames[&NodeId::Instrument(instrument.id())],
        48
    );
}

#[test]
fn instrument_mix_input_reaches_following_fx_and_contributes_latency() {
    let id = |n| uuid::Uuid::from_u128(n);
    let midi_track = TrackId::from_uuid(id(60));
    let audio_track = TrackId::from_uuid(id(61));
    let master = TrackId::from_uuid(id(62));
    let instrument = EffectInstance::new(
        InstanceId::from_uuid(id(63)),
        PluginId {
            backend: PluginBackendKind::BuiltIn,
            id: "float.synth".into(),
        },
        "instrument-slot",
        48,
    );
    let downstream = effect(64, 16);
    let sender = effect(65, 96);
    let audio = Track::from_parts(
        audio_track,
        TrackKind::Audio,
        "audio",
        vec![],
        vec![sender.clone()],
        vec![],
        Default::default(),
    );
    let midi = Track::from_parts(
        midi_track,
        TrackKind::Midi,
        "midi",
        vec![],
        vec![instrument.clone(), downstream.clone()],
        vec![],
        Default::default(),
    );
    let master_track = Track::new(master, TrackKind::Master, "master");
    let meta = ProjectMeta::new(
        1,
        ProjectId::from_uuid(id(66)),
        48_000,
        TempoMap::new(
            48_000,
            vec![TempoSegment::new(BeatTick::ZERO, SampleTime::ZERO, 120.0).unwrap()],
        )
        .unwrap(),
        TimeSignature::new(4, 4).unwrap(),
    )
    .unwrap();
    let project = Project::new(
        meta,
        vec![midi, audio, master_track],
        MixerState::with_sends(
            Some(master),
            vec![SendRoute {
                source: audio_track,
                destination: midi_track,
                gain: float_core::Db::UNITY,
                enabled: true,
                pre_fader: false,
                source_output: None,
                destination_input: None,
            }],
        ),
        vec![],
    )
    .unwrap();
    let caps = [
        (instrument.id(), InstanceCaps::default()),
        (downstream.id(), InstanceCaps::default()),
        (sender.id(), InstanceCaps::default()),
    ]
    .into_iter()
    .collect();
    let graph = lower_project(
        &project,
        &caps,
        Capacity {
            max_nodes: 32,
            max_edges: 32,
            max_delay_frames: 65_536,
            sample_format: SampleFormat::PlanarF32,
        },
    )
    .unwrap();
    assert!(
        graph
            .edges
            .iter()
            .any(|e| e.source == NodeId::Mix(midi_track)
                && e.destination == NodeId::Processor(downstream.id())),
        "MIDI-track Mix must feed following FX"
    );
    assert!(
        graph
            .edges
            .iter()
            .any(|e| e.source == NodeId::Processor(downstream.id())
                && e.destination == NodeId::PreFaderTap(midi_track))
    );
    let latency = evaluate_latency(&graph, &caps).unwrap();
    assert_eq!(latency.input_arrival_frames[&NodeId::Mix(midi_track)], 96);
    assert_eq!(
        latency.input_arrival_frames[&NodeId::Processor(downstream.id())],
        96
    );
    assert_eq!(
        latency.output_lag_frames[&NodeId::Processor(downstream.id())],
        112
    );
}

#[test]
fn instrument_output_bus_route_uses_instrument_node_identity() {
    let (mut project, mut caps) = routed_project();
    let midi_track = TrackId::from_uuid(uuid::Uuid::from_u128(12));
    let instrument_id = InstanceId::from_uuid(uuid::Uuid::from_u128(21));
    let mut midi = project.tracks()[2].clone();
    midi = Track::from_parts(
        midi_track,
        TrackKind::Midi,
        "MIDI source",
        vec![],
        midi.chain().to_vec(),
        vec![],
        Default::default(),
    );
    let mut tracks = project.tracks().to_vec();
    tracks[2] = midi;
    project = Project::new(
        project.meta().clone(),
        tracks,
        project.mixer().clone(),
        project.pool().to_vec(),
    )
    .unwrap();
    let instrument_caps = caps.get_mut(&instrument_id).unwrap();
    instrument_caps.role = semantic_graph_ir_harness::semantic_graph_ir::InstanceRole::Instrument;
    instrument_caps.output_buses.insert(0);
    instrument_caps.output_channels.insert(0, 2);
    instrument_caps.main_output_bus = Some(0);
    instrument_caps.output_latency_frames.insert(0, 32);
    let graph = lower_project(
        &project,
        &caps,
        Capacity {
            max_nodes: 32,
            max_edges: 32,
            max_delay_frames: 65_536,
            sample_format: SampleFormat::PlanarF32,
        },
    )
    .unwrap();
    assert!(
        graph
            .edges
            .iter()
            .any(|edge| edge.source == NodeId::Instrument(instrument_id)
                && edge.destination
                    == NodeId::Processor(InstanceId::from_uuid(uuid::Uuid::from_u128(22))))
    );
    evaluate_latency(&graph, &caps).expect("instrument output bus route must be evaluable");
    let mut missing_exact_caps = caps.clone();
    missing_exact_caps.remove(&instrument_id);
    assert!(matches!(
        evaluate_latency(&graph, &missing_exact_caps),
        Err(
            semantic_graph_ir_harness::semantic_graph_ir::LowerError::UnsupportedSemantic(
                "plugin output bus latency is unknown"
            )
        )
    ));
}

#[test]
fn instrument_input_bus_route_uses_instrument_node_identity() {
    let (project, mut caps) = routed_project();
    let midi_track = TrackId::from_uuid(uuid::Uuid::from_u128(13));
    let instrument_id = InstanceId::from_uuid(uuid::Uuid::from_u128(22));
    let mut midi = project.tracks()[3].clone();
    midi = Track::from_parts(
        midi_track,
        TrackKind::Midi,
        "MIDI destination",
        vec![],
        midi.chain().to_vec(),
        vec![],
        Default::default(),
    );
    let mut tracks = project.tracks().to_vec();
    tracks[3] = midi;
    let project = Project::new(
        project.meta().clone(),
        tracks,
        project.mixer().clone(),
        project.pool().to_vec(),
    )
    .unwrap();
    let instrument_caps = caps.get_mut(&instrument_id).unwrap();
    instrument_caps.role = semantic_graph_ir_harness::semantic_graph_ir::InstanceRole::Instrument;
    let graph = lower_project(
        &project,
        &caps,
        Capacity {
            max_nodes: 32,
            max_edges: 32,
            max_delay_frames: 65_536,
            sample_format: SampleFormat::PlanarF32,
        },
    )
    .unwrap();
    assert!(graph.edges.iter().any(|edge| edge.source
        == NodeId::Processor(InstanceId::from_uuid(uuid::Uuid::from_u128(21)))
        && edge.destination == NodeId::Instrument(instrument_id)));
    evaluate_latency(&graph, &caps).expect("instrument input bus route must be evaluable");
}

#[test]
fn missing_output_latency_map_falls_back_for_each_declared_bus() {
    let (project, mut caps) = routed_project();
    let fx = InstanceId::from_uuid(uuid::Uuid::from_u128(21));
    let c = caps.get_mut(&fx).unwrap();
    c.output_buses.extend([0, 7]);
    c.output_channels.extend([(0, 2), (7, 2)]);
    c.output_latency_frames.clear();
    c.main_output_bus = None;
    let graph = lower_project(
        &project,
        &caps,
        Capacity {
            max_nodes: 32,
            max_edges: 32,
            max_delay_frames: 65_536,
            sample_format: SampleFormat::PlanarF32,
        },
    )
    .unwrap();
    let plan = evaluate_latency(&graph, &caps).unwrap();
    assert_eq!(plan.output_port_lag_frames[&(fx, 0)], 32);
    assert_eq!(plan.output_port_lag_frames[&(fx, 7)], 32);
}

#[test]
fn partial_output_latency_caps_use_exact_main_and_persisted_aux_fallback() {
    let (project, mut caps) = routed_project();
    let fx = InstanceId::from_uuid(uuid::Uuid::from_u128(21));
    let target = InstanceId::from_uuid(uuid::Uuid::from_u128(22));
    let source_caps = caps.get_mut(&fx).unwrap();
    source_caps.output_buses.extend([7, 9, 11]);
    source_caps
        .output_channels
        .extend([(7, 2), (9, 2), (11, 2)]);
    source_caps.output_latency_frames.clear();
    source_caps.output_latency_frames.insert(7, 32);
    source_caps.output_latency_frames.insert(9, 200);
    source_caps.main_output_bus = Some(7);
    let target_caps = caps.get_mut(&target).unwrap();
    target_caps.input_buses.insert(2);
    target_caps.input_channels.insert(2, 2);
    let mut sends = project.mixer().sends().to_vec();
    sends.push(SendRoute {
        source: TrackId::from_uuid(uuid::Uuid::from_u128(12)),
        destination: TrackId::from_uuid(uuid::Uuid::from_u128(13)),
        gain: float_core::Db::UNITY,
        enabled: true,
        pre_fader: true,
        source_output: Some(PluginBusPort {
            instance: fx,
            bus: 11,
        }),
        destination_input: Some(PluginBusPort {
            instance: target,
            bus: 2,
        }),
    });
    let project = Project::new(
        project.meta().clone(),
        project.tracks().to_vec(),
        MixerState::with_sends(project.mixer().master_track(), sends),
        project.pool().to_vec(),
    )
    .unwrap();
    let graph = lower_project(
        &project,
        &caps,
        Capacity {
            max_nodes: 32,
            max_edges: 32,
            max_delay_frames: 65_536,
            sample_format: SampleFormat::PlanarF32,
        },
    )
    .unwrap();
    let plan = evaluate_latency(&graph, &caps).unwrap();
    assert_eq!(plan.output_port_lag_frames[&(fx, 7)], 32);
    assert_eq!(plan.output_port_lag_frames[&(fx, 9)], 200);
    assert_eq!(plan.output_port_lag_frames[&(fx, 11)], 32);
    let mut missing_main = caps.clone();
    missing_main.get_mut(&fx).unwrap().main_output_bus = None;
    assert!(matches!(
        evaluate_latency(&graph, &missing_main),
        Err(
            semantic_graph_ir_harness::semantic_graph_ir::LowerError::UnsupportedSemantic(
                "main output bus identity is missing"
            )
        )
    ));
}
