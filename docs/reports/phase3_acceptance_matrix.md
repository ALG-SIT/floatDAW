# Phase 3 Acceptance Matrix

Date: 2026-06-15

Status values: Achieved / Partial / Not achieved.

| ID | Acceptance condition | Status | Evidence |
|---|---|---|---|
| P3-1 | CLAP minimal host covers stereo effect, params/flush, state, latency | Achieved | `float-clap-host-adapter` dynamically loads the shipped binary, queries extensions, flushes parameters, loads/saves state, sends sample-offset events, and processes stereo EQ and compressor descriptors. |
| P3-2 | Plug-in state save/load/undo uses content-addressed blobs | Achieved | Service verifies state blobs, constructs replacement BuiltIn or retained CLAP processors off RT, publishes a new graph, and retires the old graph through basedrop. |
| P3-3 | PDC compensation error is zero | Achieved | BuiltIn live-delay impulse test is exact. Retained CLAP chain latency is queried from live host extensions and used to calculate graph compensation rather than trusting persisted latency metadata. |
| P3-4 | Automation commands are Available and in Tool schema | Achieved | Core capability, Tool API, MCP schema, and command-history tests are green. |
| P3-5 | Self CLAP output matches BuiltIn using tolerance modes | Achieved | `host_loaded_eq_comp_chain_matches_builtin_and_offline_rt` compares a non-flat host-loaded EQ+Comp serial chain against BuiltIn with Peak <= 1e-6 and RMS <= 1e-7; hosted offline and RT output are bit-exact. |
| P3-6 | CLAP lifecycle state machine is asserted | Achieved | Adapter owns load/instantiate/state/flush/latency/activate/start/process/stop/deactivate/drop order. Single-callback non-reentrancy is asserted. |
| P3-7 | BlockEvent maps to CLAP header time, including boundaries/order/full queue | Achieved | Scheduled boundary/order tests remain green. `block_events_reach_retained_clap_in_order_without_callback_allocations` exercises the production graph adapter. Plugin overflow mailboxes now apply per-parameter last-write-wins when the SPSC queue is full. |
| P3-8 | Automation reconnect priority 1 -> 2 -> 3 -> Orphaned | Achieved | `automation_reconnect_uses_exact_slot_plugin_then_orphan_priority`. |
| P3-9 | Automation RT evaluation and lane/manual priority | Achieved | BuiltIn and retained CLAP paths consume sample-offset parameter events; touch/latch/suspend and offline/RT tests remain green. |
| P3-10 | Plug-in failure degrades preview and reaches UI/AI | Achieved | Instantiate, verified state-load, and parameter-map failures bypass the affected chain and emit typed `GraphCompileWarning` values carried as `PreviewFidelity::Degraded`. |
| P3-11 | Bus/send is connected to RT graph and command/history | Achieved | Existing stereo pre-fader send routing and history tests remain green. |
| P3-12 | VST3 scan/instantiate/state experiment | Achieved for Phase 3 scope by ADR-0013 | Phase 3 scope is isolated scanning, structured IPC, and crash containment. SDK-backed instantiate/state moved to Phase 4. The current runtime is explicitly a non-SDK feasibility stand-in. |
| P3-13 | RT path remains alloc/lock/I/O/syscall-free | Achieved for Float-owned code | Retained adapter buffers/events are preallocated and callback allocation tests report zero. Float host glue and shipped self CLAPs make the guarantee. Third-party CLAP RT safety is not guaranteed; ADR-0014 records the boundary. |
| P3-14 | xrun worst time from backend native timestamp | Achieved in software | CPAL timestamps feed the fixed ring; desktop `AudioHost` forwards every `CallbackTiming` summary to resident `EngineServiceThread`, where metrics are updated. Real-device values remain hardware sign-off. |
| P3-15 | HTTP grant revoke UI plus real-client E2E | Achieved | Desktop setup owns a Tokio runtime and resident Streamable HTTP handle. UI grants share its registry; middleware revalidates every request. Desktop-resident E2E covers approval, reconnect, revoke, and Origin rejection. |
| P3-16 | Static parallelism reconsidered with auto-freeze | Achieved as decision | ADR-0011 remains in force. The retained-CLAP 64-track synthetic p99 is 323,333 ns at 128 frames; real-device load remains the hardware gate. |

## Final Verdict

Phase 3 software completion is claimed. No Partial or Not achieved software
condition remains. The remaining Phase 3 gate is maluyuu's physical-device and
third-party sign-off in `phase3_hardware_signoff_checklist.md`.

Implementation details and measurements are in
`docs/reports/0015_phase3_completion.md`.
