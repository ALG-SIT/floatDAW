# ADR-0013: Defer SDK-Backed VST3 Runtime to Phase 4

- Status: Accepted
- Date: 2026-06-15
- Owners: Float DAW maintainers

## Context

Phase 3 implemented an isolated `float-vst3-scanner` child process, JSON IPC,
bundle discovery, crash detection, and an aborting fixture. The remaining
`Vst3Backend` instantiate/state code is a deterministic Float DSP feasibility
stand-in. It does not load a VST3 component factory, component/controller pair,
parameter queues, or SDK stream state.

Completing an SDK-backed runtime safely requires a separate binary boundary,
platform bundle loading, component/controller lifecycle policy, state stream
compatibility, and a sandbox decision. Those concerns are the Phase 4 VST3
practical-use scope, not a prerequisite for proving Phase 3 scanner isolation.

## Decision

Phase 3's VST3 acceptance scope is:

- candidate inspection in a separate scanner process;
- structured IPC;
- scanner crash containment;
- clear identification of the existing runtime as a non-SDK feasibility
  stand-in; and
- nominative use of the VST3 format name without certification or affiliation
  claims.

SDK-backed instantiate, processing, parameter, and state support move to Phase 4.
The stand-in must not be described as a VST3 host or SDK-backed implementation.

## Consequences

- P3-12 is achieved for the explicitly narrowed Phase 3 scope.
- Phase 4 must replace, not relabel, the stand-in before real VST3 playback is
  accepted.
- The scanner remains useful and required regardless of the later runtime
  implementation.

