# 0012 Phase 3 Implementation Report

Date: 2026-06-12
Scope: Phase 3 "DAW character"

## Executive Status

This change establishes the Phase 3 project model and several independently testable
subsystems, but it does **not** complete the full Phase 3 acceptance gate. BuiltIn effects
are currently bypassed by both offline and RT graph execution. In particular,
external CLAP loading through `clack-host`, RT execution of the effect chain and automation,
Service-side state-load replacement, isolated VST3 scanning, native callback timestamp
aggregation, and HTTP revoke UI/E2E remain open.

The detailed condition-by-condition verdict is in `phase3_acceptance_matrix.md`.

## Baseline

Before Phase 3 edits, the dirty Phase 2 worktree passed:

- `cargo test --workspace`
- `cargo clippy --workspace --all-targets -- -D warnings`
- `npm test`
- `npx tsc --noEmit`
- `npm run build`
- Existing Exact golden audio and allocation tests

Baseline frontend: JS 216.74 kB / gzip 68.41 kB.
Baseline release callback measurement from Phase 2: median 750 ns / p99 917 ns /
max 2,166 ns, allocation violations 0.

## Implemented

### MSRV

- Raised workspace and Clippy MSRV from Rust 1.85 to 1.89.
- Kept `mmap-guard 0.2.0`.
- Recorded rationale in ADR-0009.

### DSP and Plugin Model

- Added backend-independent three-band EQ and feed-forward compressor cores.
- Added metadata for every parameter: stable ID, name, unit, range, default and plain
  explanation.
- Added `PluginBackend` / `PluginInstance`, backend-qualified IDs, BuiltIn EQ/Comp.
- Added deterministic parameter/state save-load and latency reporting.
- Added an asserted self-CLAP lifecycle and direct block-offset event mapping.
- Added BuiltIn vs self-wrapper tolerance regression.
- Added a limited VST3 feasibility backend for bundle discovery and Float DSP state tests.

### Core, Persistence and Commands

- Replaced effect and automation placeholders with persisted Phase 3 data.
- Added state refs, latency, enabled state, parameter maps and stable slots.
- Added lane timebase, points, target stability and orphan/suspended/incompatible states.
- Implemented effect and automation command/model internals, but kept their capabilities
  `Planned { phase: 3 }` because rendered audio does not yet apply them.
- Added `UpsertSend` / `RemoveSend`, CommandBus history and snapshot undo.
- Added `blobs/plugin_state/{blake3}` storage, deduplication, verification and manifest refs.
- Added reconnect priority implementation and tests.

### Engine and UI

- Added compile-time PDC alignment using declared effect latency.
- Added exact stereo impulse alignment regression.
- Added Bus tracks and precompiled send routing to the RT graph.
- Added effect/lane data to Tool and desktop state as read-only pending integration.
- Added typed degradation warnings for every existing effect chain, including BuiltIn, to
  analyze/render/compare.

## Not Implemented

- `clack-host` external CLAP binary loading and a distributable self `.clap` artifact.
- Engine RT processing through the BuiltIn/CLAP `PluginInstance` chain.
- Engine offline processing through the BuiltIn/CLAP `PluginInstance` chain. Offline and RT
  share `CompiledGraph::render_block_impl`, so both currently bypass the chain.
- Automation curve interpolation into per-block plug-in events and touch/latch execution.
- Service instantiate + state load + graph swap + basedrop retirement for preset loads.
- Isolated VST3 scanner process and SDK-backed instantiate/state.
- CPAL backend-native timestamp to Service p99/max/xrun aggregation.
- HTTP grant revoke desktop UI and real Streamable HTTP client E2E.
- Deadline-aware/static worker pool; deliberately deferred by ADR-0011.

Consequently, InsertEffect/SetEffectParam/SetEffectEnabled/LoadPluginPreset/
ReplacePluginChain and automation commands are not exposed in Tool schemas. Existing projects
containing an effect chain render with `PreviewFidelity::Degraded`, warning code
`builtin_processing_unavailable` or the corresponding external plug-in warning.

These gaps are functional, not documentation-only. Phase 3 must not be marked complete until
P3-1, P3-2, P3-7, P3-9, P3-10, P3-12, P3-14 and P3-15 are closed as specified in the matrix.

## Design Decisions

- ADR-0009: raise MSRV to Rust 1.89 for the existing safe mmap dependency.
- ADR-0010: choose automation timebase per lane (`Musical` or `AbsoluteSample`).
- ADR-0011: defer track parallelism until Phase 4 measurement and automatic freeze.

No existing ADR was overturned.

## Measurements

Final values:

- `cargo test --workspace`: PASS.
- `cargo clippy --workspace --all-targets -- -D warnings`: PASS, warning 0.
- Frontend test/typecheck/build: PASS.
- Frontend: JS 217.30 kB / gzip 68.56 kB.
- Frontend gzip delta from Phase 2: +0.15 kB (+0.22%).
- Release RT, 48 kHz stereo / 128 frames / 10,000 blocks:
  median 1,000 ns / p99 1,333 ns / max 6,709 ns / allocation violations 0.
- RT p99 delta from Phase 2: +416 ns (+45.4%). The absolute budget remains small, but this
  single-host regression must be rechecked after real plug-in processing is connected.
- xrun: 0 in the synthetic release callback run. Existing Service aggregation includes proxy
  underruns; backend-native timestamp aggregation is not implemented.

## Phase 4 Handoff

1. Replace the in-process CLAP façade with `clack-host` loading of a generated self-CLAP.
2. Put RT-safe processor handles directly in `CompiledGraph`; state load must build a new
   processor off RT and publish it through the existing basedrop retirement sequence.
3. Compile lane points through canonical tempo conversion into ordered BlockEvents and CLAP
   event buffers; add touch/latch/suspend behavior.
4. Add isolated VST3 scanner IPC and crash fixture before accepting arbitrary bundles.
5. Connect CPAL callback timestamps and deadlines to Service metrics.
6. Expose grant listing/revocation in trusted desktop UI and test with a real HTTP MCP client.
7. Re-run 64-track measurements before reconsidering ADR-0011.

## Manual / Hardware Verification

- Real CoreAudio output with EQ/Comp after engine-chain integration.
- Third-party CLAP stereo effect parameter/state/latency matrix.
- CLAP crash, malformed state and lifecycle abuse cases.
- VST3 scanner crash isolation and trademark review of all shipped copy.
- macOS and Windows callback timestamp/xrun behavior.
- Real HTTP client approval, reconnect, per-token revoke and Origin rejection.
- Desktop cold start, idle RAM and 64-track CPU/RAM.
