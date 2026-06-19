# 0014 Phase 3 Completion Attempt Report

Date: 2026-06-13
Scope: Task 0014, remaining Phase 3 software gates

## Executive Status

Phase 3 is **not complete** and this report does not make a false completion claim.

Task 0014 closes the real self-CLAP EQ extensions and non-flat regression, self-CLAP
graph selection, BuiltIn degraded bypass, VST3 scanner isolation, callback timestamp
aggregation primitives, and HTTP grant UI/E2E plumbing. Five acceptance conditions
remain Partial: P3-5, P3-7, P3-12, P3-14, and P3-15.

The blocking gaps are implementation gaps:

1. No compressor descriptor/DSP wrapper in the distributed self CLAP.
2. No retained generic external `clack-host` processor in `CompiledGraph`; the self-CLAP
   graph node executes the same shared RT DSP core after backend-qualified compilation.
3. VST3 instantiate/state is not SDK-backed.
4. Desktop CPAL timing summaries are not automatically submitted to `EngineService`.
5. Desktop startup does not launch and retain the Streamable HTTP server.

## Baseline

Before Task 0014 edits, the dirty Task 0013 worktree passed:

- `cargo test --workspace`
- `cargo clippy --workspace --all-targets -- -D warnings`
- `npm test -- --run`
- `npx tsc --noEmit`
- `npm run build`
- existing Exact playback/golden and allocation tests

Task 0013 reference for one track, EQ+Comp, 128 frames:

- median 4,500 ns
- p99 8,208 ns
- max 30,875 ns
- allocation violations 0

## Codex-Closed Conditions

### Real self CLAP EQ

- `float-self-clap` now executes `float-dsp::ThreeBandEq`, not a passthrough.
- Four stable CLAP parameters are exposed: low gain, mid gain, mid frequency, high gain.
- Params metadata/read, inactive and active flush, state save/load, and latency extensions
  are registered through `clack-extensions`.
- Audio processing consumes real `ParamValueEvent` input with sample offsets.
- Parameter sharing is atomic; DSP history remains audio-processor-owned.
- The process callback performs no heap allocation, locking, file I/O, or explicit syscall.
- The real dynamically loaded binary passes tolerance against BuiltIn for multiple non-flat
  settings, state restore, last-sample timing, and same-sample ordered events.

### Graph and Degraded Preview

- `backend=clap`, ID `dev.floatdaw.self-eq`, compiles as a normal effect node.
- Offline and RT rendering use the same `render_block_impl` processor chain.
- State blobs are verified before self-CLAP state decoding and graph publication.
- Graph retirement remains on the existing basedrop path.
- BuiltIn/CLAP instantiate, state, or parameter failures produce typed bypass warnings.
- `OfflineRender` carries graph warnings into Tool API `PreviewFidelity::Degraded`.
- An unavailable BuiltIn effect renders dry audio and opens successfully.

### VST3 Scanner Isolation

- Added `float-vst3-scanner` child process with JSON stdin/stdout protocol.
- Arbitrary candidate paths are inspected outside the DAW process.
- `crash-fixture.vst3` aborts the scanner; the parent receives `Vst3ScanError::Crashed`.
- Trademark review: shipped text uses “VST3” only as a nominative format name. No VST
  logo, Steinberg affiliation, or certification claim is included.

### Backend Timing Plumbing

- CPAL callback-native timestamps feed a preallocated 4,096-entry atomic interval ring.
- Control-side summaries report median, p99, max, xrun count, and sample count.
- NullBackend supports caller-supplied synthetic timestamps.
- `EngineService::record_callback_timing` maps summaries into `RuntimeMetrics`.
- Callback recording is allocation-free and lock-free.

This metric is callback arrival interval, not DSP execution duration. DSP execution time
continues to be measured explicitly around NullBackend callbacks.

### HTTP Grant Plumbing

- `HttpAuthRegistry` stores named grants separately from bearer tokens.
- Trusted UI lists grants by public ID and revokes per grant.
- Authentication middleware revalidates the registry on every request, so revoke is immediate.
- React UI provides approval, one-time token display, listing, and revoke.
- Real TCP HTTP E2E covers approval, reconnect, per-token revoke, and Origin rejection.
- Tauri command registration, permission manifest, and capability lint remain consistent.

## Remaining Partial Conditions

### P3-5 / P3-7: Generic CLAP Graph Execution

The distributed binary and real host cover EQ, params, state, latency, and event timing.
However, the graph does not retain a live dynamically loaded `clack-host` processor. It uses
the same RT DSP core for the backend-qualified self-CLAP node. A compressor self-CLAP is also
missing. Therefore full BuiltIn EQ+Comp versus host-loaded EQ+Comp closure is not claimed.

### P3-12: SDK-Backed VST3

Scanner isolation and crash containment are real. Instantiate/state remains a deterministic
Float DSP stand-in. No VST3 SDK component factory, controller, stream state, or real bundle
instantiation is implemented.

### P3-14: Desktop Automatic Aggregation

The CPAL-native producer, synthetic layer, percentile aggregation, and Service metrics sink
exist. `apps/desktop/src-tauri/src/runtime.rs` currently records timing as backend events but
does not submit the summary to the resident `EngineServiceThread`.

### P3-15: Resident Desktop HTTP Server

Grant UI and real server E2E exist, but desktop setup only starts the existing local bridge.
It does not create a Tokio server runtime, call `serve_streamable_http`, retain its handle,
and bind UI-approved grants to that resident server.

## Verification

Final automated results:

- `cargo test --workspace`: PASS.
- `cargo clippy --workspace --all-targets -- -D warnings`: PASS.
- `npm test -- --run`: PASS.
- `npx tsc --noEmit`: PASS.
- `npm run build`: PASS, JS 218.30 kB / gzip 68.77 kB.
- `scripts/test-self-clap.sh`: PASS, two real-binary tests.
- Exact plugin-free playback/golden cases: PASS.
- BuiltIn and self-CLAP graph offline/RT comparisons: PASS.
- Live PDC exact alignment: PASS.
- Callback allocation checks: 0 violations.
- VST3 scanner IPC/crash tests: PASS.
- Real Streamable HTTP auth/revoke/Origin E2E: PASS.

## RT Measurements

Environment: release profile, synthetic NullBackend, 48 kHz, stereo, 128 frames.
Synthetic xrun count was 0; allocation violations were 0.

### One Track, EQ + Compressor, 10,000 Blocks

- median: 4,916 ns
- p99: 6,333 ns
- max: 31,917 ns
- xrun: 0
- allocation violations: 0

Against Task 0013:

- median: +416 ns (+9.2%)
- p99: -1,875 ns (-22.8%)
- max: +1,042 ns (+3.4%)

The mixed direction and small absolute values are consistent with host scheduling and timer
jitter. The p99 is about 0.24% of the 2.667 ms callback period.

### 64 Tracks, EQ + Compressor Per Track, 1,000 Blocks

- average: 277,731 ns
- median: 266,458 ns
- p99: 552,750 ns
- max: 2,369,333 ns
- xrun: 0
- allocation violations: 0

Average is about 10.4%, p99 about 20.7%, and max about 88.9% of the callback period.
The max tail reinforces that device-load measurement, not NullBackend average, is the real
regression gate.

### Synthetic Variance

Task 0012/0013 runs already showed p99 variation such as 1,333 ns versus 2,333 ns with
identical code. Task 0014 similarly improved p99 while median/max moved slightly upward.
NullBackend is useful for code-path and allocation regressions, but it does not model driver
wakeup, device contention, OS scheduling, or callback deadline behavior.

## Manual Hardware Checklist for maluyuu

### Mac Studio

- Run CoreAudio at 48 kHz / 128 frames for 10 minutes with 64 EQ+Comp tracks.
- Record CPAL callback interval median/p99/max/xrun and explicit DSP duration statistics.
- Audibly verify EQ automation at block boundaries and preset graph swaps.
- Verify PDC with an impulse/null test through a real CLAP reporting non-zero latency.
- Start the future resident desktop HTTP server; approve, reconnect, revoke one token, and
  verify a disallowed Origin is rejected.
- Measure desktop cold start and idle RSS.

### Windows Notebook

- Repeat the 64-track test through WASAPI shared mode.
- Verify scanner crash containment with a real malformed `.vst3` bundle.
- Verify a real VST3 component can be instantiated and state can round-trip after the SDK
  experiment replaces the stand-in.
- Repeat HTTP approval/reconnect/revoke/Origin checks.

### Third-Party CLAP

- Parameter enumeration and inactive/active flush.
- State round-trip and malformed-state rejection.
- Dynamic latency change and PDC graph rebuild.
- Main-thread callback request.
- Remove/replace while RT still references the old graph.
- Crash and invalid event behavior.

## ADR

No new ADR was added.

- ADR-0009 remains the MSRV decision.
- ADR-0010 remains the automation timebase decision.
- ADR-0011 remains the static-parallelism deferral.
- ADR-0012 remains the CLAP unsafe-boundary isolation decision.

The remaining items are unfinished implementations, not approved architecture deviations.
