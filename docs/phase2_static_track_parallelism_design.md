# Phase 2 Static Track Parallelism Design Memo

Date: 2026-06-12

Implementation is deferred because the measured single-thread callback p99 at 128 frames is
750 ns and does not justify additional synchronization risk.

## Proposed Split

- Compile contiguous audio-track groups into independent jobs.
- Each job renders into a preallocated stereo scratch buffer.
- The callback sums completed scratch buffers in stable track order for deterministic output.
- Buses, sends, sidechains, and shared plugin instances form graph cut barriers.

## Notification

- Service publishes a generation and preallocated job descriptors through a seqlock.
- Workers observe the generation, render one assigned range, and publish completion counters.
- The callback never allocates, locks, waits on an OS primitive, or submits dynamic work.
- A missed deadline falls back to the previous completed buffer and increments an xrun counter.

## Preallocated State

- fixed job descriptor array sized at graph compile;
- per-worker stereo scratch buffers sized to maximum callback frames;
- atomic generation/completion counters;
- no callback-side vectors, channels, mutexes, or filesystem access.

Implementation requires a benchmark showing sustained callback budget pressure and must retain
the existing single-thread path as the deterministic fallback.
