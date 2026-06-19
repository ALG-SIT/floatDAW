# ADR-0017: Sandbox Heartbeat and Crash Detection

- Status: Accepted
- Date: 2026-06-19
- Owners: Float DAW maintainers

## Context

Crash containment requires detecting process exit or heartbeat loss outside the
RT path and surfacing plug-in health to UI and AI consumers.

## Decision

Service-side `SandboxSupervisor` owns child process handles and polls health
with `try_wait`. A child that exits or misses the configured heartbeat deadline
is `PluginHealth::Unavailable`; RT nodes bypass when their health flag is
cleared. Heartbeat and process polling are non-RT operations only.

The minimal child process currently reports `ready` and supports clean
teardown. Periodic heartbeat messages and graph-health propagation to the
desktop state are deferred.

## Consequences

- The host process does not crash when the child exits.
- RT callback code has only an atomic health read.
- UI/AI health surfacing is a required follow-up before full acceptance.
