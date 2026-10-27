use std::collections::HashMap;

use float_core::{
    BeatTick, InstanceId, Project, ProjectId, ProjectMeta, SampleTime, TempoMap, TempoSegment,
    TimeSignature, Track, TrackId, TrackKind,
};
use semantic_graph_ir_harness::semantic_graph_ir::{
    Capacity, GraphIr, InstanceCaps, LatencyPlan, LowerError, SampleFormat, evaluate_latency,
    lower_project,
};

/// Compiles an existing borrowed Project using runtime capabilities and explicit ceilings.
pub fn compile_project_snapshot(
    project: &Project,
    caps: &HashMap<InstanceId, InstanceCaps>,
) -> Result<(GraphIr, LatencyPlan), LowerError> {
    let graph = lower_project(
        project,
        caps,
        Capacity {
            max_nodes: 1024,
            max_edges: 4096,
            max_delay_frames: 65_536,
            sample_format: SampleFormat::PlanarF32,
        },
    )?;
    let latency = evaluate_latency(&graph, caps)?;
    Ok((graph, latency))
}

fn main() {
    let project_id = ProjectId::from_uuid(uuid::Uuid::from_u128(1));
    let master = TrackId::from_uuid(uuid::Uuid::from_u128(2));
    let meta = ProjectMeta::new(
        1,
        project_id,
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
        vec![Track::new(master, TrackKind::Master, "master")],
        float_core::MixerState::new(Some(master)),
        vec![],
    )
    .unwrap();
    let (_graph, _latency) = compile_project_snapshot(&project, &HashMap::new()).unwrap();
}
