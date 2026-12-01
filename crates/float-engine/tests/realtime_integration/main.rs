//! Engine integration tests that audit real-time allocations.

// Keep allocation audits active in all modules in this executable.
#[global_allocator]
static ALLOCATOR: assert_no_alloc::AllocDisabler = assert_no_alloc::AllocDisabler;

mod export_and_metronome_tests;
mod master_output_mapping;
mod metering_0071a;
mod plugin_bus_buffers_gate;
mod preamp_integration;
mod recording_0054;
