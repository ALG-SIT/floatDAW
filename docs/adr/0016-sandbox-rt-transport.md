# ADR-0016: Sandbox RT Transport

- Status: Accepted
- Date: 2026-06-19
- Owners: Float DAW maintainers

## Context

The host audio callback must not allocate, lock, perform file I/O, or issue
syscalls. A sandbox that is late or dead must degrade the plug-in node rather
than stalling the callback.

## Decision

The architectural target is a fixed-block shared-memory ring with host-side
wait-free read and deadline fallback to bypass or silence. Phase 4 task 0016
implements the host-side wait-free contract as `SandboxGainChain`: fixed
capacity, preallocated state, atomic parameter delivery, fixed delay line, and
explicit unhealthy bypass.

The concrete cross-process shared-memory ring remains incomplete in this task.
The current code has no host-callback process polling or child IPC and is
therefore suitable only as the first graph-connected tenant slice.

## Consequences

- The live `CompiledGraph` can route audio through a sandbox tenant without
  callback allocation or blocking.
- PDC sees sandbox latency via `latency_samples`.
- A follow-up must replace the in-memory bridge with true shared memory before
  claiming cross-process RT audio transport acceptance.
