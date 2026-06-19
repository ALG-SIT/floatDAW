# ADR-0023: Per-Instance Sandbox Process Gate After Transport

- Status: Accepted
- Date: 2026-06-19
- Owners: Float DAW maintainers

## Context

ADR-0015 selected one sandbox process per foreign plug-in instance. Task 0017 is
the first implementation with real cross-process audio transport.

## Decision

Keep the per-instance process model for the next task. The deterministic
transport proves that a killed child is contained by the host callback and that
PDC can remain fixed under transport jitter. The model is not yet approved for
large real projects: NullBackend and synthetic runs are semantic tests, not
device-performance evidence.

## Consequences

- Task 0018 may proceed to the SDK-backed VST3 adapter on top of the same
  transport contract.
- Before static track parallelism, auto-freeze, or broad per-instance rollout,
  real-device 64-track measurements must decide whether per-instance processes
  remain viable or need pooling/batching.

