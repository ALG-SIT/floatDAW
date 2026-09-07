# Float DAW current implementation status

Updated: 2026-09-07
Baseline audit: `docs/reports/0088_project_implementation_audit_20260907.md`
Remediation: `docs/reports/0088_remediation_20260907.md`

This is the single current-status entry point. Older phase plans and gap analyses are historical
snapshots; they do not override this page or the architecture documents listed in `AGENTS.md`.

## Status vocabulary

| State | Meaning |
| --- | --- |
| Implemented | Product code exists; no verification claim is implied. |
| Automated verified | Deterministic unit/integration/agent acceptance covers the behavior. |
| Native verified | A named OS/device/plugin matrix has been exercised. |
| Model-quality verified | A frozen corpus beats its baseline and satisfies quality/runtime/license gates. |
| Release-ready | Automated, native, security, migration, documentation, and support gates all pass. |

“Phase complete” in historical reports means complete for that report's stated software scope. It
must not be converted into a release-readiness percentage.

## Current capability index

| Capability | Current state | Primary evidence | Remaining release gate |
| --- | --- | --- | --- |
| CommandBus, atomic Batch, proposals, Undo | Automated verified | `crates/float-core/tests`, `crates/float-engine/tests/engine_service_flow.rs` | Full CI and migration matrix |
| Save/load/autosave/recovery/GC, live opaque plugin state | Automated verified | `phase1_persistence.rs`; `engine_service_flow.rs`; sandbox state roundtrip | Native crash/power-loss and commercial-plugin campaign |
| Playback, loop, automation, meter map, MIDI expression | Automated verified | engine integration tests and desktop Vitest | Native device matrix |
| Recording (single take) | Automated verified | `recording_0054.rs`; agent recording path | Native audio/MIDI input matrix |
| Loop recording, punch, takes/comping | Not implemented | — | Record→laps→takes→comp→Undo→reload acceptance |
| Bus sends and PDC | Automated verified | playback/plugin integration tests | External sidechain remains unsupported |
| Folder/group/VCA | Not implemented | — | Separate organizational hierarchy and VCA Command vocabulary |
| External sidechain ports | Not implemented | — | Cycle validation, PDC, and kick→compressor golden audio fixture |
| WAV/AIFF/FLAC/MP3/AAC/ALAC import | Implemented | Symphonia decode→project-rate proxy path | Codec fixture matrix and patent/license review |
| Local/cloud AI providers | Automated verified at boundary | `ai_provider_tests.rs`, automation RPC | Provider availability and cloud consent are runtime conditions |
| Audio ML mechanisms | Implemented | training/ONNX smoke and worker degrade tests | Model-quality gates below |
| CLAP/VST3/AU hosting | Automated state/degrade verified | opaque state save/reload tests; plugin degrade matrix | Native plugin support matrix below |

## Model-quality gates

Each shipped model must publish its exact corpus hash, train/validation project split, license,
redistribution permission, compressed size, peak RSS, and p50/p95 latency. A worker absence or
rejected model must remain a labelled fallback, never a silent equivalent.

| Function | Quality threshold | Runtime threshold |
| --- | --- | --- |
| Audio embedding search | recall@10 ≥ 0.80 and ≥ +0.10 over metadata-only baseline on a frozen, rights-cleared corpus | p95 ≤ 100 ms/query, peak RSS ≤ 512 MiB |
| Two-stem separation | median SI-SDR improvement ≥ 6 dB; no evaluated class below 3 dB | ≥ 1× realtime on supported CPU, peak RSS ≤ 1 GiB |
| Audio-to-MIDI | onset-tolerant note F1 ≥ 0.80 and beat/downbeat F1 ≥ 0.85 | p95 ≤ 0.5× clip duration, peak RSS ≤ 1 GiB |
| Audio-to-parameter | grouped-project holdout MAE beats train-mean baseline by ≥ 15%; non-zero target contract mandatory | p95 ≤ 100 ms, peak RSS ≤ 512 MiB |

Until a row has a checked, dated evidence report, the UI must label it experimental and identify
the DSP/manual fallback.

## Native plugin support matrix gate

A release support claim requires a dated row per plugin name/version, OS version, architecture,
sample rate, and buffer size. The run must cover scan, instantiate, editor open/close, parameter
automation, opaque state save in one process and reload in a new process, deliberate crash,
degraded reopen, latency change, and PDC audio comparison. Missing rows mean “unverified”, not
“supported”. SDK-absent degrade tests remain a separate automated gate.

## Planned DAW vocabulary

Loop takes/comping, Folder/Group/VCA, and external sidechain are intentionally listed as unsupported
instead of being inferred from loop playback, Bus tracks, or compressors. Their acceptance sequences
are the ones in the table above. Each must enter through new Core Commands and CommandBus; UI- or
engine-only state is not an acceptable partial implementation.

## Maintainability gate before the next feature phase

`App.tsx`, `PianoRoll.tsx`, `Timeline.tsx`, the desktop facade, and Tool API remain large ownership
surfaces. Line count alone is not a release defect, but new cross-cutting work must not add another
independent async lifecycle directly to those roots. Extract in this order, preserving behavior with
tests at each boundary: waveform request/cache ownership; AI request/cancel/resync ownership;
recording/pending-take state machine; settings apply/rollback; then view-only composition. A broad
rewrite without those executable boundaries is not an accepted implementation of F44.
