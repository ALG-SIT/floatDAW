# 0016 Phase 4 VST3 Sandbox Report

Scope: foreign-plugin sandbox foundation and first VST3 backend tenant.

## Status

Partial achievement. The code now has a dedicated `float-plugin-sandbox` crate,
a `float-plugin-host` child process, supervisor spawn/teardown tests, a
wait-free host-side sandbox-gain bridge, and live `CompiledGraph` routing for
`vst3:dev.floatdaw.sandbox-gain`. SDK-backed Steinberg VST3 component/controller
loading is not complete and is not claimed.

Phase 3 remains software-complete but hardware sign-off is still pending. This
task did not touch static track parallelism or auto-freeze. No Phase 4 summary
file was created.

## Implementation

- Added `crates/float-plugin-sandbox`.
- Added `float-plugin-host` child process binary.
- Added `SandboxSupervisor` for Service-side spawn, polling, and teardown.
- Added `SandboxGainChain` with atomic parameter delivery, fixed delay line,
  unhealthy bypass, and no host-callback process polling.
- Connected `PluginBackendKind::Vst3` id `dev.floatdaw.sandbox-gain` to the live
  `CompiledGraph` effect path.
- Exposed `EffectInstance::set_param` so tests and callers can construct
  parameterized effect fixtures without command-bus indirection.

## ADRs

- ADR-0015: one sandbox process per plug-in instance; in-process foreign
  execution rejected.
- ADR-0016: shared-memory fixed-block ring is the target; task 0016 implements
  only the wait-free host-side bridge slice.
- ADR-0017: Service-side heartbeat/crash detection; RT sees only atomic health.
- ADR-0018: official Steinberg VST3 SDK 3.8+ is the compatibility target; SDK
  adapter still deferred.
- ADR-0019: offline sandbox rendering is synchronous only for deterministic
  tenants; otherwise previews must degrade.

## Acceptance Matrix

| # | Condition | Status | Evidence |
|---|---|---|---|
| 1 | Real VST3 example plug-in instantiated in sandbox and heard through live `CompiledGraph` | Not achieved | Live graph routes `vst3:dev.floatdaw.sandbox-gain`; real SDK-backed VST3 loading is not implemented. |
| 2 | SIGKILL sandbox during playback does not xrun, node bypasses, Degraded/health surfaces | Partial | `SandboxGainChain::mark_unhealthy` bypass is tested. Real SIGKILL-to-graph health propagation and UI/AI surfacing are not complete. |
| 3 | VST3 state blob save/load/undo reproduces output | Not achieved | Existing content-addressed blob machinery remains available; VST3 SDK state stream integration is not implemented. |
| 4 | Cross-process latency is PDC-compensated with zero phase error | Partial | `pdc_aligns_tracks_through_vst3_sandbox_latency_exactly` proves graph PDC for sandbox-gain latency. True cross-process transport latency is not yet measured. |
| 5 | Sample-offset parameter events survive bridge | Partial | `sandbox_bridge_bypasses_when_unhealthy` asserts bridge event offset retention. Existing RT event enum cannot yet address sandbox `"gain"` in live playback. |
| 6 | Host callback has no alloc/lock/file/syscall; ring read wait-free | Partial | Sandbox-gain RT methods use atomics and fixed storage. Workspace clippy and allocation-gated tests pass. True shared-memory ring remains deferred. |
| 7 | Offline render handles sandbox or marks Degraded | Partial | Deterministic sandbox-gain offline and RT are bit-exact in `vst3_sandbox_gain_runs_in_live_compiled_graph_and_offline_matches_rt`. General SDK-backed VST3 offline policy is ADR-only. |
| 8 | Phase 0-3 tests green and no-plugin golden bit-exact maintained | Achieved for software tests | `cargo test --workspace` passed after this change, including existing golden/bit-exact tests. Phase 3 hardware sign-off remains outside this task. |

## Verification

Passed:

- `cargo test -p float-plugin-sandbox -- --nocapture`
- `cargo test -p float-plugin-sandbox -p float-engine vst3_sandbox -- --nocapture`
- `cargo test -p float-engine pdc_aligns_tracks_through_vst3_sandbox_latency_exactly -- --nocapture`
- `cargo test --workspace`
- `cargo clippy --workspace --all-targets -- -D warnings`
- `cd apps/desktop && npm test`
- `cd apps/desktop && npx tsc --noEmit`
- `cd apps/desktop && npm run build`

The clippy run required two existing warning cleanups outside the sandbox slice:
deriving `Default` for automation enums and replacing one CLAP adapter range
loop with an iterator.

## Measurements

No device-performance claim is made. NullBackend and synthetic timings remain
run-to-run variable and must not be used as device-performance evidence. This
task's targeted tests prove semantics only.

## Known Gaps

- Official Steinberg SDK-backed VST3 adapter crate is not implemented.
- No real VST3 example plug-in is loaded or processed.
- Cross-process audio transport is not true shared memory yet.
- Child heartbeat is minimal `ready`/process-exit supervision, not periodic
  heartbeat with measured detection latency.
- Health and `PreviewFidelity::Degraded` are not yet surfaced from a killed
  sandbox process through desktop/UI/API state.
- Existing RT event address enum needs a backend-neutral plug-in parameter form
  before sandbox parameters can be driven live by sample-offset events.
- VST3 state save/load/undo through content-addressed blobs remains future work.

## Changed Files

- `Cargo.toml`
- `Cargo.lock`
- `crates/float-clap-host-adapter/src/lib.rs`
- `crates/float-core/src/project.rs`
- `crates/float-engine/Cargo.toml`
- `crates/float-engine/src/graph.rs`
- `crates/float-engine/tests/playback_phase0.rs`
- `crates/float-plugin-sandbox/Cargo.toml`
- `crates/float-plugin-sandbox/src/lib.rs`
- `crates/float-plugin-sandbox/src/bin/float-plugin-host.rs`
- `crates/float-plugin-sandbox/tests/sandbox.rs`
- `docs/adr/0015-foreign-plugin-sandbox-process-model.md`
- `docs/adr/0016-sandbox-rt-transport.md`
- `docs/adr/0017-sandbox-heartbeat-and-crash-detection.md`
- `docs/adr/0018-vst3-sdk-binding-choice.md`
- `docs/adr/0019-sandbox-offline-render-policy.md`
- `docs/reports/0016_phase4_vst3_sandbox.md`
