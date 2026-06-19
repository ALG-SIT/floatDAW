# ADR-0027: Configurable Sandbox Slack

- Status: Accepted
- Date: 2026-06-19
- Owners: Float DAW maintainers

## Context

ADR-0021 fixed sandbox latency at one 128-frame block. This works for the
deterministic gain fixture and AGain-class light processors, but heavier real
plug-ins plus deferred child RT priority can miss a one-block deadline.

## Decision

Keep the default at one block for current tests, and represent transport slack as
`SANDBOX_TRANSPORT_LATENCY_BLOCKS` rather than baking the value into graph logic.
The ring remains eight blocks, leaving room for a later runtime/configured read
offset.

## Consequences

- Current PDC remains `processor_latency + 128` samples.
- Reports must state that synthetic/NullBackend tests do not prove heavy
  plug-in or real-device behavior.
- Follow-up work should make read offset/ring depth user or engine configurable
  before approving third-party VST3 loads broadly.

