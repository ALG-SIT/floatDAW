# ADR-0020: Shared-Memory Sandbox Audio Transport

- Status: Accepted
- Date: 2026-06-19
- Owners: Float DAW maintainers

## Context

Task 0016 proved only an in-process deterministic sandbox-gain bridge. Phase 4
now needs real audio crossing a process boundary while preserving the host audio
callback rule: no allocation, lock, file I/O, or syscall.

## Decision

Use one fixed-size memory-mapped transport per sandbox tenant. The host creates a
file-backed mapping before playback, spawns the child with the mapping path, and
then treats the mapping as a fixed-block ring:

- block size: 128 stereo frames;
- ring depth: 8 blocks;
- header: atomic input sequence, output sequence, frame count, health flag,
  gain bits, and child delay samples;
- payload: input and output sample rings stored as atomic `f32` bit patterns.

The host callback publishes input by writing the next block and atomically
advancing `input_sequence`. It never waits for the child. Output is consumed only
when `output_sequence` has reached the fixed target sequence; otherwise the node
falls back without blocking.

The current implementation uses portable file-backed mmap setup through
`memmap2`. Mapping creation/opening and child process spawn are non-RT only. The
unsafe mmap pointer conversion is isolated in `float-plugin-sandbox`; RT-facing
APIs expose only safe methods.

## Consequences

- Audio really crosses the host/child process boundary for the deterministic
  sandbox-gain transport tests.
- Host RT work is bounded to atomic loads/stores and fixed slice traversal.
- The file-backed mapping path works on macOS and Windows. Named shared-memory
  handles can replace the backing file later without changing the RT contract.

