//! Phase 0 adoption gate for `basedrop`.
//!
//! The default stress size is intentionally CI-friendly. Run the full gate with:
//! `cargo test -p float-engine --test basedrop_adoption_gate graph_swap_stress_full_10000 -- --ignored --exact --nocapture`

#[cfg(not(miri))]
#[global_allocator]
static ALLOCATOR: assert_no_alloc::AllocDisabler = assert_no_alloc::AllocDisabler;

mod poc;

use poc::run_gate;

#[test]
fn graph_swap_stress_ci() {
    let metrics = run_gate(256, true);
    assert_eq!(metrics.swap_count, 256);
    assert_eq!(metrics.measured_swap_blocks, 256);
    assert_eq!(metrics.allocation_violations, 0);
    eprintln!("{metrics}");
}

#[test]
#[ignore = "full local adoption gate; the non-ignored test is the CI-sized version"]
fn graph_swap_stress_full_10000() {
    let metrics = run_gate(10_000, true);
    assert_eq!(metrics.swap_count, 10_000);
    assert_eq!(metrics.measured_swap_blocks, 10_000);
    assert_eq!(metrics.allocation_violations, 0);
    eprintln!("{metrics}");
}

#[test]
fn shared_cell_miri_smoke() {
    let metrics = run_gate(32, false);
    assert_eq!(metrics.swap_count, 32);
    assert_eq!(metrics.measured_swap_blocks, 32);
    eprintln!("{metrics}");
}
