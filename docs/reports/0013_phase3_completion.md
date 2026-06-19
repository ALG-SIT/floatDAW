# 0013 Phase 3 Execution-Layer Completion Report

Date: 2026-06-13
Scope: Task 0013, Phase 3 execution-layer connection

## Executive Status

Phase 3 is **not complete**.

This task closes the BuiltIn execution path, automation evaluation, state-load graph
replacement, and live-path PDC. It also adds a distributable self CLAP and proves that
`clack-host` can load and process that binary. The remaining external-host extensions,
isolated VST3 scanner, backend-native timing aggregation, and HTTP revoke UI/client E2E
are functional gaps, not documentation gaps.

Closed in this task: P3-2, P3-3, P3-4, P3-6, P3-8, P3-9, P3-11, P3-13.

Still open or partial: P3-1, P3-5, P3-7, P3-10, P3-12, P3-14, P3-15.

The requested P3-1, P3-7, P3-10, P3-12, P3-14, and P3-15 closure cannot be claimed.

## Baseline Before Task 0013 Edits

The dirty Task 0012 worktree passed:

- `cargo test --workspace`
- `cargo clippy --workspace --all-targets -- -D warnings`
- `npm test`
- `npx tsc --noEmit`
- `npm run build`
- Exact playback/golden and callback allocation tests

Task 0012 recorded median 1,000 ns / p99 1,333 ns / max 6,709 ns / allocation
violations 0. A fresh pre-edit run on 2026-06-13 measured median 1,000 ns /
p99 2,333 ns / max 22,042 ns / allocation violations 0, showing expected
single-host scheduling jitter. Comparisons below use the required Task 0012 p99.

## Implemented

### Shared BuiltIn Execution

- `CompiledGraph::render_block_impl` now processes per-track BuiltIn EQ/Comp handles.
- Offline preview and RT playback use the same processor path.
- `CompiledGraph` owns lock-free `RtPluginProcessor` handles directly.
- DSP parameters and history are held in atomics; callback processing allocates and locks
  neither memory nor files.
- BuiltIn-only preview returns `PreviewFidelity::Full`.
- Effect and automation commands are `Available` and present in Tool/MCP schemas.
- Existing plugin-free Exact cases remain bit-exact.
- Added effect golden coverage proving offline and RT output are bit-exact to each other.

### Automation

- Active lane points are converted through the canonical `TempoMap` at graph compile time.
- RT performs allocation-free ordered linear interpolation.
- Active lanes override persisted manual parameter values.
- BlockEvent writes implement touch, latch, suspend, and resume behavior.
- Reconnect priority 1 -> 2 -> 3 -> Orphaned remains covered.

### State Load and Retirement

- Project-open uses a project-directory-aware `GraphCompiler`.
- State blobs are read and BLAKE3-verified on the Service side.
- A replacement processor is built before graph publication.
- Existing `SharedCell` publication and basedrop retirement reclaim the old graph/processors.
- `preset_load_graph_swaps_and_undo_restores_state_ref_audio` proves audible preset load,
  state_ref round-trip, undo audio restoration, two swaps, and three graph retirements.

### PDC

- Compensation is now `maximum_chain_latency - track_chain_latency`.
- `test.latency` is a real fixed-delay processor, not metadata-only alignment.
- `pdc_aligns_tracks_through_a_live_latency_processor_exactly` verifies zero-sample phase
  error through the live processor chain.

### External Self CLAP

- Added `float-self-clap` as a `clack-plugin` cdylib.
- Added `float-clap-host-adapter` as the isolated dynamic-loader boundary.
- `scripts/build-self-clap.sh` produces `dist/FloatDSP.clap`.
- `scripts/test-self-clap.sh` builds the binary, loads it with `clack-host`, runs the CLAP
  lifecycle, processes stereo audio, and applies Peak <= 1e-6 / RMS <= 1e-7 tolerance.

The shipped self CLAP currently exposes the default flat EQ audio path only. CLAP params,
flush, state, latency extensions, and real CLAP parameter-event input remain open.

## Verification

Final automated results:

- `cargo test --workspace`: PASS.
- `cargo clippy --workspace --all-targets -- -D warnings`: PASS.
- `npm test`: PASS.
- `npx tsc --noEmit`: PASS.
- `npm run build`: PASS, JS 217.30 kB / gzip 68.56 kB.
- `scripts/test-self-clap.sh`: PASS using an actual dynamically loaded binary.
- Exact plugin-free playback cases: PASS.
- BuiltIn effect offline/RT exact comparison: PASS.
- Live-path PDC exact comparison: PASS.
- Callback allocation checks, including EQ+Comp: 0 violations.

## RT Measurement With Processing Connected

Configuration: release, 48 kHz, stereo, 128 frames, one audio track, BuiltIn EQ followed
by BuiltIn compressor, 10,000 blocks.

- median: 4,500 ns
- p99: 8,208 ns
- max: 30,875 ns
- allocation violations: 0
- synthetic xrun: 0

Against Task 0012 p99 1,333 ns, p99 increased by 6,875 ns (+515.8%). This is the
expected cost of running two stateful DSP processors and atomic DSP state rather than
bypassing the chain. The p99 remains about 0.31% of the 2.667 ms callback period.

This is a synthetic NullBackend result. P3-14 remains open because CPAL backend-native
timestamps are not aggregated into Service p99/max/xrun metrics.

## 64-Track Measurement

Configuration: release, 64 audio tracks, one EQ and one compressor per track, 128 frames,
1,000 blocks.

- elapsed: 275.165 ms
- average callback: 275,164 ns
- allocation violations: 0
- average callback share of 2.667 ms period: about 10.3%
- `/usr/bin/time -l` maximum RSS for the complete Cargo test process: 91,258,880 bytes
  (about 87.0 MiB)
- reported peak memory footprint: 74,482,240 bytes (about 71.0 MiB)

RSS includes the Rust test harness and loaded test binary, so it is not a desktop idle-RAM
measurement.

## Remaining Functional Gaps

1. External CLAP host: params/flush, state, latency extensions and external processor
   integration into `CompiledGraph`.
2. BlockEvent conversion into a real CLAP input event buffer, including boundary,
   same-sample ordering, and queue-full behavior.
3. Self CLAP non-default EQ/Comp processing and extension round-trips.
4. Isolated VST3 scanner process, IPC protocol, crash fixture, SDK-backed instantiate/state,
   and final trademark review.
5. CPAL backend-native callback timestamp to Service p99/max/xrun aggregation.
6. Desktop HTTP grant listing/revoke UI and real Streamable HTTP client E2E.
7. Convert BuiltIn instantiate/state-load failures into typed bypass/degraded preview
   results instead of returning a render error.
8. Real CoreAudio playback and third-party CLAP hardware/manual verification.

## ADR

- Added ADR-0012: isolate CLAP dynamic loading and generated CLAP C ABI entry code in
  dedicated adapter/distribution crates.
- ADR-0009, ADR-0010, and ADR-0011 remain unchanged.

## Manual and Hardware Verification Remaining

- CoreAudio playback with audible EQ, compressor, automation, preset swap, and PDC.
- Third-party CLAP lifecycle, malformed state, latency change, parameter flush, and crash cases.
- VST3 scanner crash isolation on macOS and Windows.
- CPAL native timestamp/xrun behavior under real device load.
- HTTP approval, reconnect, per-token revoke, Origin rejection, and desktop UI.
- Desktop cold start and idle RAM.
