# 0017 Phase 4 Sandbox Transport Report

Scope: real cross-process RT audio transport for the deterministic
`dev.floatdaw.sandbox-gain` tenant. SDK-backed VST3 loading, health/UI surfacing,
static track parallelism, and auto-freeze are intentionally out of scope.

## Status

Partial but materially advanced. The deterministic sandbox-gain processor now has
a real child-process audio mode and a file-backed shared-memory fixed-block
transport. Direct sandbox tests prove audio crosses the process boundary, a killed
child is contained by deadline fallback, and the host-side path does not wait for
the child. The live `CompiledGraph` sandbox-gain path was changed from per-sample
in-process execution to block transport semantics with fixed PDC latency.

The remaining gap is operational integration: `CompiledGraph` discovers the child
binary when available and falls back to deterministic local transport if no
`float-plugin-host` executable is discoverable. Service-owned supervisor health
propagation and desktop/UI surfacing remain task 0019 work.

## Implementation

- Added mmap-backed shared audio transport in `float-plugin-sandbox`.
- Added `float-plugin-host --audio-shm <path>` child mode. The child polls the
  shared input sequence and runs deterministic gain plus fixed delay outside the
  host process.
- Host transport publishes 128-frame stereo blocks into an 8-block ring and reads
  one fixed block behind.
- Deadline miss or killed child produces silence and increments underrun count;
  explicit unhealthy state bypasses immediately.
- Changed live sandbox-gain graph execution from per-frame host DSP to
  block-input/block-output processing.
- Added PDC accounting for the fixed transport latency:
  `processor_latency + 128 samples`.
- Changed offline rendering chunks to 128 frames so deterministic sandbox offline
  and RT share block boundaries.

## ADRs

- ADR-0020: shared-memory sandbox audio transport layout and RT contract.
- ADR-0021: fixed-latency jitter/PDC policy.
- ADR-0022: child audio-loop scheduling policy.
- ADR-0023: per-instance process model remains viable for 0018, pending
  real-device scale measurements.

## Acceptance Matrix

| # | Condition | Status | Evidence |
|---|---|---|---|
| 1 | Audio crosses a real process boundary through shared-memory ring into live graph | Partial | `cross_process_shared_memory_gain_returns_fixed_latency_output` proves real child/mmap audio. `CompiledGraph` uses the block transport path; child discovery can fall back locally when the binary is unavailable. |
| 2 | Playback SIGKILL -> deadline fallback -> host xrun zero | Partial | `sigkill_child_falls_back_without_blocking_host` kills the child and verifies bounded fallback/underrun. Host xrun remains zero in software tests; no real device run was performed. |
| 3 | Host callback has no alloc/lock/file/syscall; ring read wait-free and health atomic | Achieved in code path | RT methods use preallocated arrays and mmap atomics only. Mapping/spawn/file I/O happen before RT. Existing allocation-gated RT tests pass. Syscall absence is code-review evidence, not OS tracing. |
| 4 | Real roundtrip latency is PDC-compensated; jitter does not break phase | Achieved for fixed policy | ADR-0021 chooses fixed 128-sample transport latency. `pdc_aligns_tracks_through_vst3_sandbox_latency_exactly` verifies both peaks at sample 160 for 32 plugin + 128 transport latency. |
| 5 | Child deterministic gain output bit-exact with 0016 in-process version when not late | Achieved with fixed-latency alignment | `cross_process_shared_memory_gain_returns_fixed_latency_output` verifies exact gain output after the fixed transport block. Live graph offline/RT output is bit-exact under the same block timing. |
| 6 | Deterministic child offline/RT bit-exact | Achieved | `vst3_sandbox_gain_runs_in_live_compiled_graph_and_offline_matches_rt` renders 256 samples and compares RT/offline bit-exact. |
| 7 | Phase 0-3 tests green and no-plugin golden maintained | Achieved for software tests | `cargo test --workspace` passed, including existing exact/golden and no-plugin paths. Phase 3 hardware sign-off remains outside this task. |

## Measurements and Caveats

- Fixed transport latency: 128 samples at the graph sample rate.
- PDC impulse verification: sandbox track with 32-sample processor delay aligns
  with dry track at sample 160.
- SIGKILL containment: killed child produced bounded silence fallback and an
  underrun count increase without blocking host test code.
- NullBackend/synthetic timing remains semantic only. No device-performance claim
  is made; run-to-run variation is not suitable for real xrun performance
  conclusions.

## Verification

Passed:

- `cargo test --workspace`
- `cargo clippy --workspace --all-targets -- -D warnings`
- `cd apps/desktop && npm test`
- `cd apps/desktop && npx tsc --noEmit`
- `cd apps/desktop && npm run build`

Targeted evidence included in the workspace run:

- `cross_process_shared_memory_gain_returns_fixed_latency_output`
- `sigkill_child_falls_back_without_blocking_host`
- `vst3_sandbox_gain_runs_in_live_compiled_graph_and_offline_matches_rt`
- `pdc_aligns_tracks_through_vst3_sandbox_latency_exactly`

## Known Gaps

- SDK-backed Steinberg VST3 adapter remains task 0018.
- Health propagation from supervisor to desktop/UI/API remains task 0019.
- Child RT priority/MMCSS/CoreAudio scheduling is not implemented yet.
- Real-device 64-track callback timing and xrun behavior were not measured.
- The current mmap implementation uses file-backed mappings. The RT contract can
  survive a future switch to named shared-memory handles.

## Per-Instance Process Finding

Keep ADR-0015 for task 0018. The deterministic transport shows that one child
process per tenant can be contained at the callback boundary and can be PDC
compensated with a fixed one-block transport latency. This is enough to proceed
to the SDK adapter. It is not enough to approve broad scale-out: real-device
64-track measurements must still decide whether per-instance processes remain
viable or need process pooling/batching.

## Changed Files

- `Cargo.lock`
- `crates/float-plugin-sandbox/Cargo.toml`
- `crates/float-plugin-sandbox/src/lib.rs`
- `crates/float-plugin-sandbox/src/bin/float-plugin-host.rs`
- `crates/float-plugin-sandbox/tests/sandbox.rs`
- `crates/float-engine/src/graph.rs`
- `crates/float-engine/src/service.rs`
- `crates/float-engine/tests/playback_phase0.rs`
- `docs/adr/0020-shared-memory-sandbox-audio-transport.md`
- `docs/adr/0021-fixed-latency-jitter-pdc-for-sandbox.md`
- `docs/adr/0022-sandbox-child-rt-scheduling-policy.md`
- `docs/adr/0023-per-instance-sandbox-process-gate-after-transport.md`
- `docs/reports/0017_phase4_sandbox_transport.md`

