# ADR-0015: Foreign Plug-in Sandbox Process Model

- Status: Accepted
- Date: 2026-06-19
- Owners: Float DAW maintainers

## Context

ADR-0014 states that Float DAW cannot guarantee arbitrary third-party CLAP or
VST3 real-time behavior when foreign C++ runs in the host audio callback. Phase
4 therefore needs a process boundary before SDK-backed VST3 becomes a supported
runtime tenant.

## Decision

Use one sandbox process per foreign plug-in instance as the default Phase 4
model. The host owns a Service-side supervisor that spawns, polls, and tears
down `float-plugin-host`. Host RT code never waits for process state.

The first implementation adds `float-plugin-sandbox` and a minimal
`float-plugin-host` child binary. The live graph tenant currently wired for
tests is `vst3:dev.floatdaw.sandbox-gain`; it proves graph integration and
deadline/bypass semantics, but it is not yet a Steinberg SDK-backed processor.

## Consequences

- Crashes and hangs are isolated to one plug-in instance.
- Per-instance process overhead is accepted until real-device numbers justify a
  shared-process model.
- Third-party CLAP sandbox migration can reuse the same supervisor contract.
- In-process foreign plug-in execution is rejected as a supported path.
