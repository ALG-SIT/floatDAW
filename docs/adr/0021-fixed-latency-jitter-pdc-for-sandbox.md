# ADR-0021: Fixed-Latency Jitter PDC for Sandbox Transport

- Status: Accepted
- Date: 2026-06-19
- Owners: Float DAW maintainers

## Context

Cross-process sandbox audio has scheduler jitter. A PDC value can only preserve
phase if the audio graph observes a deterministic latency.

## Decision

Adopt fixed worst-case latency for Phase 4 sandbox transport. The host reads one
fixed block behind the latest input sequence. Therefore sandbox-gain reports:

`processor_latency_samples + 128 transport samples`

When the expected output block is not available by callback time, the node emits
silence for that block and increments the underrun counter. Explicit unhealthy
state may bypass immediately. Adaptive latency compensation is rejected for this
phase because it would make graph PDC time-varying.

## Consequences

- Jitter cannot move successfully delivered blocks relative to the graph PDC
  position.
- The sandbox path adds one 128-sample transport block even for zero-latency
  deterministic processors.
- Late or killed children create bounded silence/underrun events rather than
  phase drift or host xrun.

