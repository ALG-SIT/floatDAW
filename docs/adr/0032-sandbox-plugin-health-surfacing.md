# ADR-0032: Sandbox Plug-in Health Surfacing

- Status: Accepted
- Date: 2026-06-19
- Owners: Float DAW maintainers

## Context

Phase 4 VST3 sandboxing can keep playback alive after a child process fails, but the health state was not visible to the desktop UI or Tool API. ADR-0017 only covered initial readiness and process exit, so a child that remains alive but stops making progress was not classified. ADR-0028 covered unavailable VST3 degradation, but did not define live crash surfacing or recovery policy.

The RT callback must remain alloc-free and lock-free. Heartbeat reads, process polling, UI propagation, and AI/API serialization must stay outside the RT path. A user-initiated plug-in removal or graph teardown must not be reported as a crash.

## Decision

Sandbox plug-in health is classified as:

- `Available`: child heartbeat is fresh and no recent Service-observed deadline bypass exists.
- `BypassedUnhealthy`: RT has bypassed the child after output deadline misses; the child may recover.
- `Crashed`: child process exited unexpectedly or stopped heartbeating before the deadline.
- `Unavailable`: instantiate failed or required SDK/bundle/plug-in material is unavailable.
- `IntentionallyClosed`: the engine deliberately closed the sandbox during graph teardown or explicit shutdown.

Sandbox audio children increment a shared-memory heartbeat every 100 ms. Service-side polling treats a heartbeat that has not advanced for 500 ms as `Crashed`. These values are intentionally conservative relative to the current 128-frame sandbox quantum and are not used by RT scheduling.

Graph teardown marks sandbox instances `IntentionallyClosed` before terminating the child process. An unmarked child exit or heartbeat deadline miss is classified as `Crashed`.

Health is surfaced as typed data through `EngineSnapshot`, Tool API `get_project_overview`, `get_track_detail`, and `get_capabilities`, then through `DesktopStateView` and React state. Project-provided strings are not interpolated into health status values.

`PreviewFidelity::Degraded` includes live health warnings when any current plug-in is `Crashed`, `Unavailable`, or `BypassedUnhealthy`.

Recovery is manual. The desktop exposes a retry action for `Crashed` and `Unavailable` that republishes a freshly compiled graph for the current project. Automatic respawn is not used because a crashing plug-in could otherwise loop in the background.

## Consequences

Users can distinguish a crashed or missing sandbox plug-in from a silent mix disappearance.

AI clients can state that a plug-in is currently unavailable and that preview fidelity is degraded using structured fields.

The RT path still only reads atomic health and shared-memory ring state. Heartbeat evaluation, process polling, child termination, graph republish, and UI events remain non-RT.

The 100 ms / 500 ms heartbeat policy is synthetic and should be revisited with real plug-in hangs on target hardware.

Formal VST3 terminate sequencing remains out of scope and is still assigned to task 0021.

## Alternatives Considered

Automatic respawn after crash was rejected because repeated crashes could create a respawn loop and obscure the failure from the user.

Polling from the React UI was rejected. Health travels through the existing desktop state/event path.

Classifying all child exits as `Crashed` was rejected because graph teardown and user-driven removal would become false crash reports.
