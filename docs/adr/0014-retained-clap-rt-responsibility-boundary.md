# ADR-0014: Retained CLAP RT Responsibility Boundary

- Status: Accepted
- Date: 2026-06-15
- Owners: Float DAW maintainers

## Context

`CompiledGraph` now retains dynamically loaded `clack-host` processors and calls
them for every audio block. CLAP permits third-party code to execute on the audio
thread, so Float DAW cannot prove that arbitrary plug-ins allocate, lock, perform
I/O, or issue syscalls.

## Decision

`float-clap-host-adapter` owns the dynamic library entry, instance, activated
audio processor, preallocated audio buffers, and preallocated event buffers.
Service-side construction performs descriptor lookup, state load, parameter
flush, latency query, and activation. The audio-processing thread performs
start/process/stop. The RT graph fills fixed buffers and maps ordered
`BlockEvent` values to CLAP parameter events.

Float-owned host glue and the shipped Float EQ/compressor CLAP implementations
must not allocate, lock, perform I/O, or issue explicit syscalls in the callback.
The adapter asserts single-callback, non-reentrant access. State load and
lifecycle transitions remain off RT; replacement uses graph publication and
basedrop retirement.

Float DAW guarantees adherence to CLAP's main-thread/audio-thread and
activate/process lifecycle contract. It does not guarantee third-party plug-in
RT behavior. Third-party crash and resource isolation remain Phase 4 sandbox
work.

## Consequences

- Retained processors are direct graph references; RT performs no registry
  lookup.
- Foreign process failure leaves the pre-copied dry block in place.
- Instantiate, state, and parameter failures produce typed degraded-preview
  warnings before publication.
- Allocation gates prove Float glue plus the shipped self CLAPs, not arbitrary
  third-party binaries.
