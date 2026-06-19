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

## Consequences

- The implementation proves process isolation and deadline containment before
  adding platform-specific thread priority code.
- Real-device sign-off must still record child scheduling policy, callback
  duration, and underrun behavior on macOS and Windows.

