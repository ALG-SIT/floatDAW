//! Consumer-side compilation checks for the scheduler/runtime handoff.
//!
//! These tests pin the public seam, not production runtime integration.

use std::time::Instant;

use float_engine::{BudgetProvenance, CompiledGraph, DeadlineWorkerPool, WorkerPoolConfig};

/// The runtime must capture `callback_started_at` before callback setup and reuse
/// that same value for every chunk of the callback, rather than recapturing here.
fn render_chunk(
    pool: &mut DeadlineWorkerPool,
    graph: &CompiledGraph,
    timeline_start: u64,
    render_start: u64,
    transport_epoch: u64,
    output: &mut [f32],
    callback_started_at: Instant,
) -> bool {
    pool.try_render_with_callback_start(
        graph,
        timeline_start,
        render_start,
        transport_epoch,
        output,
        callback_started_at,
    )
}

#[test]
fn m4_runtime_consumer_compiles_against_absolute_callback_api() {
    // The method and the compiling caller must keep exactly the same units,
    // authority and timestamp type. The real pool behavior is tested in-unit.
    std::hint::black_box(render_chunk);
}

#[test]
fn m4_runtime_budget_reserves_all_downstream_work_before_adoption() {
    // Configured profile example, not measured hardware qualification:
    // Master/mix/fallback/SRC/format/safety are aggregated outside RT.
    let config = WorkerPoolConfig::new(2, 128, 64, 4096)
        .with_callback_budget(2_000_000, 500_000, BudgetProvenance::Configured)
        .unwrap()
        .with_serial_track_threshold(4);
    let budget = config.callback_budget.unwrap();
    assert_eq!(budget.adoption_window_ns, 1_500_000);
    assert!(budget.may_adopt_at(1_499_999, 0));
    assert!(!budget.may_adopt_at(1_500_000, 0));
    assert_eq!(config.serial_track_threshold, 4);
}
