//! v3.1 §J Phase 1: graph swap stress test.
//!
//! Publishes a large number of graph replacements while an active RT thread keeps
//! processing blocks, then verifies every retired graph was reclaimed exactly once
//! through the Service-owned basedrop Collector.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use float_core::{
    Actor, AddTrack, ApplyContext, Batch, Command, CommandBus, CommandPolicy, MixerState,
    PermissionLevel, Project, ProjectId, ProjectMeta, TimeSignature, Timestamp, TrackId, TrackKind,
};
use float_engine::{EngineService, EngineServiceThread};
use uuid::Uuid;

const SWAPS: u64 = 1_000;

fn context(timestamp: i64) -> ApplyContext {
    ApplyContext::execute(
        Actor::User,
        Timestamp::new(timestamp),
        CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 16),
    )
}

#[test]
fn thousand_graph_swaps_under_active_rt_are_all_reclaimed() {
    let project = Project::new(
        ProjectMeta::new(
            1,
            ProjectId::from_uuid(Uuid::from_u128(1)),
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
    let service = EngineService::new(CommandBus::new(project), HashMap::new(), 64).unwrap();
    let (service_thread, rt) = EngineServiceThread::spawn(service).unwrap();

    // RT thread keeps reading the SharedCell graph for the whole stress run.
    let stop = Arc::new(AtomicBool::new(false));
    let rt_stop = Arc::clone(&stop);
    let rt_thread = std::thread::spawn(move || {
        let mut callback = rt.into_callback();
        let mut output = [0.0f32; 512];
        let mut blocks = 0u64;
        while !rt_stop.load(Ordering::Acquire) {
            callback(&mut output);
            blocks = blocks.wrapping_add(1);
        }
        blocks
    });
    service_thread.transport().play();

    let track_id = TrackId::from_uuid(Uuid::from_u128(2));
    service_thread
        .apply_batch(
            Batch::new(
                "stress track",
                vec![Command::AddTrack(AddTrack {
                    id: track_id,
                    kind: TrackKind::Audio,
                    name: "Stress".to_owned(),
                })],
            ),
            context(0),
        )
        .unwrap();

    for _ in 0..SWAPS {
        // Parameter-only commits intentionally update the active graph in place.
        // Exercise actual SharedCell publication explicitly for this swap stress test.
        service_thread.reinstantiate_plugins().unwrap();
    }

    stop.store(true, Ordering::Release);
    let processed_blocks = rt_thread.join().unwrap();
    assert!(processed_blocks > 0, "RT thread must have processed blocks");

    // The Service reclaims retired graphs on its own schedule. A fixed 150 ms
    // sleep missed the last one in about 7% of runs on a loaded machine, so
    // poll until it catches up; a graph that is never reclaimed still fails.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let collected = loop {
        let metrics = service_thread.runtime_metrics().unwrap();
        if metrics.graphs_retired == metrics.graph_swaps || std::time::Instant::now() >= deadline {
            break metrics;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    };
    assert_eq!(collected.graph_swaps, SWAPS + 1);
    // Every previously published graph has been reclaimed; the current graph
    // remains active until ordered shutdown below.
    assert_eq!(collected.graphs_retired, collected.graph_swaps);

    // Ordered shutdown reclaims every remaining graph through the Collector; the
    // double-drop audit inside CompiledGraph::drop asserts exactly-once reclamation.
    let metrics = service_thread.shutdown().unwrap();
    assert_eq!(metrics.graph_swaps, SWAPS + 1);
    assert_eq!(metrics.graphs_retired, metrics.graph_swaps + 1);
}
