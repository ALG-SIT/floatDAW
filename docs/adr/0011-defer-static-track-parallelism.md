# ADR-0011: Defer Static Track Parallelism and Worker Pools

- Status: Accepted
- Date: 2026-06-12
- Owners: Float DAW maintainers

## Context

Phase 2 measured a 128-frame callback p99 of 917 ns with no allocation violations. Phase 3
adds stateful plug-in processors, PDC, sends, and automation. Parallel execution would require
exclusive processor ownership, preallocated jobs and scratch, deadline cancellation, and a
defined fallback when a worker misses the callback deadline.

## Decision

Keep the single RT callback execution model in Phase 3. Do not introduce the Phase 2 static
split or a deadline-aware worker pool yet.

Reconsider in Phase 4 together with automatic freeze. The entry criteria are:

- a representative 64-track plug-in project exceeds the callback budget;
- processor ownership and CLAP thread-pool interaction are specified;
- jobs, queues, and scratch are fully preallocated;
- a missed worker deadline produces bounded silence/bypass behavior without blocking RT;
- freeze can remove expensive static tracks before adding scheduler complexity.

## Consequences

Phase 3 preserves the proven allocation-free callback path and avoids concurrency around
mutable plug-in state. Large projects may use more of one core until Phase 4 measurement
justifies parallel scheduling.
