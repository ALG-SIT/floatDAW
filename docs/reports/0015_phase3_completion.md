# 0015 Phase 3 Software Completion Report

Date: 2026-06-15
Scope: Task 0015, Phase 3 software closeout

## Executive Verdict

**Phase 3 software completion is claimed.**

P3-5, P3-7, P3-13, P3-14, and P3-15 are Achieved. P3-12 is Achieved for
the Phase 3 scope established by ADR-0013: isolated VST3 scanning and crash
containment. SDK-backed VST3 instantiate/state is Phase 4 work.

No known Phase 3 software implementation gap remains. The only remaining gate is
maluyuu's hardware and third-party sign-off in
`phase3_hardware_signoff_checklist.md`.

## Baseline Before Task 0015

The dirty Task 0014 worktree passed before edits:

- `cargo test --workspace`
- `cargo clippy --workspace --all-targets -- -D warnings`
- frontend test, TypeScript check, and production build
- `scripts/test-self-clap.sh`

Task 0014 reference:

| Case | Median | p99 | Max | xrun | Allocation violations |
|---|---:|---:|---:|---:|---:|
| 1 track, EQ+Comp, 10,000 blocks | 4,916 ns | 6,333 ns | 31,917 ns | 0 | 0 |
| 64 tracks, EQ+Comp, 1,000 blocks | 266,458 ns | 552,750 ns | 2,369,333 ns | 0 | 0 |

## Retained CLAP Integration

`float-clap-host-adapter` now provides retained processors and chains. Each
processor owns its dynamic entry, `clack-host` instance, started audio processor,
audio ports, planar scratch, CLAP event buffers, and lifecycle state.
`CompiledGraph` directly owns the retained chain; RT performs no Service
registry lookup.

Service-side graph compilation performs:

1. content-addressed state verification;
2. descriptor lookup and instantiate;
3. state load and initial parameter flush;
4. latency-extension query;
5. activate in stopped state; and
6. graph publication.

Preset/state changes reconstruct the hosted processor before publication. The
old graph and processors remain alive until basedrop retirement. No state load,
activation, deactivation, or dynamic loading occurs in the callback. The
processing thread performs CLAP start before first process and stop before an
old graph is released for retirement; Service later deactivates the stopped
instance.

The shipped `FloatDSP.clap` now exports:

- `dev.floatdaw.self-eq`: four parameters, state, latency, sample-offset events;
- `dev.floatdaw.self-comp`: five parameters, state, latency, sample-offset events.

The full non-flat EQ+Comp serial chain is tested against BuiltIn processing with
Peak <= 1e-6 and RMS <= 1e-7. The hosted graph's offline and RT renders are
bit-exact.

## Events, Failure, and PDC

`BlockEvent::SetPluginParam` is translated by the production graph path to a
numeric CLAP parameter event with the original block-local sample offset.
Boundary partitioning and same-sample insertion order remain covered.

The fixed SPSC overflow path now supports plug-in events as well as track events.
When full, each target/parameter mailbox retains the latest value. Gesture/write
mode is retained with the event.

Retained chain latency is the sum of values queried through live CLAP latency
extensions. PDC no longer uses persisted CLAP latency metadata as its source.

Instantiate, state, or parameter-map failures bypass processing and emit typed
warnings. Offline preview still opens and reports `PreviewFidelity::Degraded`.

## RT Responsibility Boundary

Float-owned host glue and the shipped Float EQ/compressor perform no allocation,
locking, file I/O, or explicit syscall in the callback. Buffers and event storage
are allocated before publication, and non-reentrant single-callback access is
asserted.

Float DAW guarantees correct CLAP lifecycle and main-thread/audio-thread
separation. It does **not** guarantee third-party CLAP RT behavior. Sandboxing
and foreign-code containment remain Phase 4 work. ADR-0014 records this boundary.

## Desktop Timing and HTTP

The desktop audio-host polling loop now forwards every
`BackendEvent::CallbackTiming` summary to the resident `EngineServiceThread`.
The Service updates callback median, p99, worst interval, and xrun metrics.
Physical-device values remain a hardware measurement.

Desktop setup now creates and retains a Tokio runtime plus
`StreamableHttpHandle`. Trusted UI approval uses the same `HttpAuthRegistry`
clone as server middleware. Every request revalidates its bearer token, so
per-grant revoke takes effect immediately. The server's cancellation token also
terminates the outer Axum accept loop, fixing shutdown join behavior.

The desktop-resident E2E covers approval, reconnect, per-grant revoke, and
disallowed Origin rejection.

## VST3 Scope

ADR-0013 moves SDK-backed component/controller instantiate, processing,
parameter, and state support to Phase 4. Phase 3's completed VST3 deliverable is
the isolated scanner, structured IPC, and crash containment.

The existing in-process implementation is documented as a deterministic Float
DSP feasibility stand-in. It is not SDK-backed and is not described as a VST3
host.

## RT Measurements

Environment: release profile, synthetic NullBackend, 48 kHz, stereo, 128 frames.
The reported xrun count is synthetic and remained zero. Allocation violations
were zero.

Final warm retained-CLAP run:

| Case | Average | Median | p99 | Max | xrun | Alloc |
|---|---:|---:|---:|---:|---:|---:|
| 1 track, host-loaded EQ+Comp, 10,000 blocks | 4,877 ns | 4,625 ns | 6,458 ns | 23,166 ns | 0 | 0 |
| 64 tracks, host-loaded EQ+Comp, 1,000 blocks | 280,245 ns | 271,625 ns | 323,333 ns | 415,875 ns | 0 | 0 |

Difference from Task 0014:

| Case | Median delta | p99 delta | Max delta |
|---|---:|---:|---:|
| 1 track | -291 ns (-5.9%) | +125 ns (+2.0%) | -8,751 ns (-27.4%) |
| 64 tracks | +5,167 ns (+1.9%) | -229,417 ns (-41.5%) | -1,953,458 ns (-82.4%) |

As in 0014, NullBackend timing is sensitive to host scheduling and does not
replace real CoreAudio/WASAPI sign-off. The mixed direction of the deltas is not
treated as a device-performance claim.

## Codex-Closed Conditions

- Retained dynamic `clack-host` processor ownership in `CompiledGraph`.
- Self EQ and compressor CLAP descriptors and DSP wrappers.
- Production BlockEvent adapter, boundary/order coverage, and full-queue
  last-write-wins.
- Host latency extension to PDC.
- Off-RT state reconstruction, graph swap, and basedrop retirement.
- Typed degraded bypass on instantiate/state/parameter failure.
- Full EQ+Comp BuiltIn-versus-hosted tolerance regression.
- Hosted offline/RT bit-exact regression.
- Desktop callback-summary forwarding.
- Resident desktop Streamable HTTP startup, lifetime, revoke revalidation, and
  E2E.
- VST3 Phase 4 scope transfer and stand-in clarification.

## maluyuu Hardware Sign-Off

Codex did not claim physical-device or third-party results. Required checks are
separated in `docs/reports/phase3_hardware_signoff_checklist.md`:

- CoreAudio and WASAPI sustained 64-track load;
- backend-native callback and DSP-duration measurements;
- audible automation/state-swap checks;
- non-zero-latency CLAP PDC;
- packaged desktop HTTP flow;
- cold-start and idle RSS;
- third-party CLAP lifecycle/state/latency/main-thread behavior; and
- malformed real VST3 scanner fixtures.
