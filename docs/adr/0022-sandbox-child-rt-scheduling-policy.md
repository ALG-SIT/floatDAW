# ADR-0022: Sandbox Child RT Scheduling Policy

- Status: Accepted
- Date: 2026-06-19
- Owners: Float DAW maintainers

## Context

The child process now performs audio DSP. It has timing obligations, but it must
not be allowed to compromise the host callback deadline.

## Decision

For task 0017, the child loop is a dedicated polling audio loop over the shared
memory sequence counters. It does not use locks or file I/O in its audio loop.
Platform-specific RT priority elevation is deferred until real device runs,
because priority APIs differ across CoreAudio/macOS and Windows MMCSS.

The host contract does not depend on child scheduling success. A late child is
contained by fixed-latency output probing and silence fallback.

### Windows amendment (2026-10-02)

Windows sandbox processing workers opt into the MMCSS `Pro Audio` task with
`AvSetMmThreadCharacteristicsW`, then request `AVRT_PRIORITY_HIGH`. This setup
happens once before the polling/processing loop; the loop itself gains no
allocation, lock, file-I/O, logging, or scheduling calls. A thread-owned guard
calls `AvRevertMmThreadCharacteristics` when the worker exits.

MMCSS is an optimization, not a plug-in availability requirement. If either
opt-in or priority selection fails, the worker continues at its existing
priority and the parent's fixed-latency underrun containment remains in force.
AU workers use the same guard (a no-op off Windows), as do the deterministic
sandbox audio tenants, so every Windows child processing loop follows one
policy.

## Consequences

- Process isolation and deadline containment remain authoritative even when
  Windows MMCSS registration succeeds.
- Real-device sign-off must still record callback duration and underrun
  behavior; Windows MMCSS success is not itself a deadline guarantee.
- macOS platform-specific scheduling remains deferred.

