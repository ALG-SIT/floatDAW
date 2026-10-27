//! Demonstrates an external consumer of `float_engine::semantic_graph_ir`'s public API.
//!
//! The example builds a project, supplies explicit instance capabilities and graph
//! capacity, lowers the project into the semantic graph IR, and evaluates output
//! latency. It also checks that an unsupported sample format is rejected during
//! lowering. This demonstrates component-level graph lowering and validation; it
//! does not define a generic DAG interface or exercise the native runtime.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use float_core::{
    BeatTick, EffectInstance, InstanceId, MixerState, PluginBackendKind, PluginId, Project,
    ProjectId, ProjectMeta, SampleTime, TempoMap, TempoSegment, TimeSignature, Track, TrackId,
    TrackKind,
};
use float_engine::semantic_graph_ir::{
    Capacity, InstanceCaps, LowerError, SampleFormat, evaluate_latency, lower_project,
};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let project_id = ProjectId::from_uuid(uuid::Uuid::from_u128(1));
    let source_id = TrackId::from_uuid(uuid::Uuid::from_u128(2));
    let master_id = TrackId::from_uuid(uuid::Uuid::from_u128(3));
    let instance_id = InstanceId::from_uuid(uuid::Uuid::from_u128(4));

    let mut effect = EffectInstance::new(
        instance_id,
        PluginId {
            backend: PluginBackendKind::BuiltIn,
            id: "float.eq".into(),
        },
        "consumer-example-eq",
        64,
    );
    effect.set_param("wet".into(), 0.75);
    let meta = ProjectMeta::new(
        1,
        project_id,
        48_000,
        TempoMap::new(
            48_000,
            vec![TempoSegment::new(BeatTick::ZERO, SampleTime::ZERO, 120.0)?],
        )?,
        TimeSignature::new(4, 4)?,
    )?;
    let project = Project::new(
        meta,
        vec![
            Track::from_parts(
                source_id,
                TrackKind::Audio,
                "Example source",
                vec![],
                vec![effect],
                vec![],
                Default::default(),
            ),
            Track::new(master_id, TrackKind::Master, "Master"),
        ],
        MixerState::new(Some(master_id)),
        vec![],
    )?;

    let caps = InstanceCaps {
        input_buses: BTreeSet::from([0]),
        output_buses: BTreeSet::from([0, 1]),
        input_channels: BTreeMap::from([(0, 2)]),
        output_channels: BTreeMap::from([(0, 2), (1, 1)]),
        output_latency_frames: BTreeMap::from([(0, 96), (1, 12)]),
        main_output_bus: Some(0),
        ..InstanceCaps::default()
    };
    let caps = HashMap::from([(instance_id, caps)]);
    let capacity = Capacity {
        max_nodes: 64,
        max_edges: 128,
        max_delay_frames: 4096,
        sample_format: SampleFormat::PlanarF32,
    };
    let graph = lower_project(&project, &caps, capacity)
        .expect("the example project and declared plugin capabilities should lower");
    let latency = evaluate_latency(&graph, &caps)
        .expect("the example graph should have a valid latency plan");
    assert!(
        graph
            .processors
            .iter()
            .any(|processor| processor.instance == instance_id)
    );
    assert_eq!(
        latency.output_port_lag_frames.get(&(instance_id, 0)),
        Some(&96)
    );
    assert_eq!(
        latency.output_port_lag_frames.get(&(instance_id, 1)),
        Some(&12)
    );
    assert!(latency.final_output_lag_frames >= 96);

    let unsupported = Capacity {
        sample_format: SampleFormat::Unsupported(7),
        ..capacity
    };
    assert!(matches!(
        lower_project(&project, &caps, unsupported),
        Err(LowerError::UnsupportedSampleFormat(7))
    ));

    println!(
        "semantic IR: {} nodes, {} edges, output lag {} frames",
        graph.nodes.len(),
        graph.edges.len(),
        latency.final_output_lag_frames
    );
    Ok(())
}
