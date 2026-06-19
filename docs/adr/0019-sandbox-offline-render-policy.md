# ADR-0019: Sandbox Offline Render Policy

- Status: Accepted
- Date: 2026-06-19
- Owners: Float DAW maintainers

## Context

Offline preview, compare preview, and A/B rendering share `CompiledGraph`
semantics today. Plug-in sandboxing breaks the old assumption that offline and
RT are automatically identical unless the sandbox has an explicit offline drive
mode.

## Decision

Offline rendering may drive a sandbox tenant synchronously only when that tenant
has deterministic fixed-block semantics and no dependency on wall-clock child
process timing. Otherwise the preview must be marked
`PreviewFidelity::Degraded` with an explicit warning.

The task 0016 sandbox-gain tenant is deterministic and is rendered through the
same graph path offline and RT. Real SDK-backed VST3 offline driving remains
deferred until the adapter can run process-replacing blocks synchronously in the
sandbox.

## Consequences

- The no-plugin and deterministic sandbox-gain paths remain offline/RT
  bit-exact.
- Arbitrary third-party VST3 offline rendering is not claimed.
- `render_preview` and `compare_preview` must receive degradation warnings for
  unsupported sandbox tenants in a follow-up.
