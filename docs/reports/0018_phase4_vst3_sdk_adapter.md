# 0018 Phase 4 VST3 SDK Adapter Report

Scope: put a real Steinberg VST3 SDK-backed processor on top of the 0017
sandbox transport. Result: partial. The SDK-backed processor itself is not
complete.

## Status

Partial / not acceptance-complete.

Implemented:

- `float-vst3` adapter crate boundary with SDK checkout discovery and typed
  unavailable errors.
- Locked sandbox transport mappings via `mlock` to reduce RT page-fault/writeback
  risk.
- Deterministic fixture namespace cleanup:
  `builtin-test:dev.floatdaw.sandbox-gain` child tenant and
  `dev.floatdaw.sandbox-gain-test` graph fixture id.
- Backend-neutral RT plug-in parameter addresses:
  `ClapParamId(u32)` and `Vst3ParamId(u32)`.
- Live sample-offset `Vst3ParamId(0)` event coverage through the sandbox gain
  fixture.
- Real VST3 unavailable path: `plugin_unavailable` warning, degraded preview
  through the existing warning pipeline, and no silent fake substitution.
- Local deterministic fallback now applies the same fixed processor latency as
  the child path, preserving PDC tests when no child is configured.

Not implemented:

- Official Steinberg VST3 SDK CMake build integration.
- AGain/adelay example build and load.
- VST3 module factory, `IComponent`/`IEditController`, setupProcessing, stream
  state, and process-replacing ABI calls.
- VST3 `getState`/`setState` content-addressed blob roundtrip.
- Real VST3 reported latency + transport PDC phase verification.

## ADRs

- ADR-0024: VST3 SDK adapter binding plan.
- ADR-0025: locked sandbox transport mapping.
- ADR-0026: backend-neutral plug-in parameter address.
- ADR-0027: configurable sandbox slack.
- ADR-0028: unavailable/degraded policy for real VST3.

## Acceptance Matrix

| # | Condition | Status | Evidence |
|---|---|---|---|
| 1 | Official Steinberg VST3 SDK 3.8+ builds; example plug-in loads in child | Not achieved | `float-vst3` exists only as boundary/discovery. SDK CMake/ABI integration was not completed. |
| 2 | AGain runs through 0017 shared-memory live `CompiledGraph` | Not achieved | Deterministic sandbox fixture still proves the transport; no AGain processing yet. |
| 3 | VST3 state blob save/load/undo roundtrip | Not achieved | Existing `float-persist` blob path remains available, but VST3 get/set state is not implemented. |
| 4 | Backend-neutral parameter address drives VST3 param live | Partial | `backend_neutral_vst3_param_id_drives_sandbox_gain_test_live` drives `Vst3ParamId(0)` through the sandbox fixture. Real VST3 param ids are not yet exercised. |
| 5 | VST3 latency + 128 transport PDC phase verifies | Partial | `pdc_aligns_tracks_through_sandbox_gain_test_latency_exactly` verifies fixture latency + transport. Real VST3 latency query is not implemented. |
| 6 | child/SDK unavailable -> Unavailable/Degraded, no silent fake | Achieved for compile path | `unavailable_sdk_vst3_is_bypassed_with_typed_degraded_warning` emits `plugin_unavailable` and renders bypassed audio. |
| 7 | Transport mapping avoids RT page-fault path | Partial | `mlock` is applied during mapping setup on this platform. Named shm/Windows `VirtualLock` remains open. |
| 8 | Deterministic fixture renamed; `vst3:` reserved for real SDK-backed tenants | Achieved in active code | Fixture tenant/id moved to `builtin-test:` / `sandbox-gain-test`; `dev.floatdaw.sandbox-gain` now warns unavailable. Older historical reports still mention the old name. |
| 9 | Phase 0-3 and 0017 tests stay green | Partial verified | Targeted Rust package tests pass. Full workspace/desktop verification is listed below. |

## Verification

Passed in this run:

- `cargo test -p float-vst3`
- `cargo test -p float-plugin-sandbox`
- `cargo test -p float-engine`
- `cargo test --workspace`
- `cargo clippy --workspace --all-targets -- -D warnings`
- `cd apps/desktop && npm test`
- `cd apps/desktop && npx tsc --noEmit`
- `cd apps/desktop && npm run build`

Clippy completed with warnings denied.

## Measurements and Caveats

- Fixed transport latency remains 128 samples.
- Sandbox ring depth remains 8 blocks.
- PDC fixture peak alignment remains sample 160 for 32 samples processor delay +
  128 samples transport delay.
- NullBackend/synthetic tests are semantic correctness checks only. They do not
  prove real device xrun behavior or heavy plug-in scheduling.

## License and Trademark Notes

The intended SDK source is the official Steinberg VST3 SDK 3.8+ under MIT.
Example plug-ins such as AGain must be built from SDK source for reproducible CI.
License notices and VST/VST3 trademark usage must be preserved when the SDK
build is added.

## Known Issues

- The largest task, C++ SDK build and ABI integration, remains open.
- `mlock` can fail under OS memory-lock limits; current code treats that as a
  setup error.
- Windows needs named shared memory plus `VirtualLock` before RT-safety sign-off.
- One-block slack is enough for the light deterministic fixture, but heavy real
  plug-ins may need a larger configured read offset/ring policy.
- Child RT priority remains deferred per ADR-0022.

## Changed Files

- `Cargo.toml`
- `Cargo.lock`
- `crates/float-vst3/Cargo.toml`
- `crates/float-vst3/src/lib.rs`
- `crates/float-plugin-sandbox/Cargo.toml`
- `crates/float-plugin-sandbox/src/lib.rs`
- `crates/float-plugin-sandbox/tests/sandbox.rs`
- `crates/float-engine/src/event.rs`
- `crates/float-engine/src/graph.rs`
- `crates/float-engine/tests/playback_phase0.rs`
- `docs/adr/0024-vst3-sdk-adapter-binding-plan.md`
- `docs/adr/0025-locked-sandbox-transport-mapping.md`
- `docs/adr/0026-backend-neutral-plugin-parameter-address.md`
- `docs/adr/0027-configurable-sandbox-slack.md`
- `docs/adr/0028-vst3-unavailable-degraded-policy.md`
- `docs/reports/0018_phase4_vst3_sdk_adapter.md`

## Handoff

Next task 0019 should surface sandbox health/UI/API state. The VST3 follow-up
must start at SDK acquisition/CMake build, then implement `float-vst3` ABI
loading in `float-plugin-host`, AGain state/param/latency tests, and finally
heavy plug-in slack plus child RT priority sign-off. AU and third-party CLAP
sandbox migration remain later work.
