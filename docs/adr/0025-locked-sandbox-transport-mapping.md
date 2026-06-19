# ADR-0025: Locked Sandbox Transport Mapping

- Status: Accepted
- Date: 2026-06-19
- Owners: Float DAW maintainers

## Context

ADR-0020 used file-backed `memmap2` mappings for the sandbox audio ring. Mapping
creation is non-RT, but a file-backed mapping can still incur major page faults
or dirty-page writeback under memory pressure.

## Decision

Keep the current path-based mapping protocol for this step, but call `mlock` on
the full mapping immediately after creation/open. Mapping and locking happen
outside the audio callback. RT access remains fixed atomic loads/stores.

Named shared memory remains the preferred portable end state: `shm_open` on
macOS/Linux and `CreateFileMapping` on Windows. The path-backed mapping survives
for now because child handoff already exists and the locked pages close the
immediate RT page-fault/writeback gap on the tested macOS path.

## Consequences

- RT callbacks do not intentionally touch pageable transport memory.
- Mapping setup can fail if the OS refuses the lock; this is a non-RT
  instantiate failure and must surface as unavailable/degraded for real plug-ins.
- Windows still needs a `VirtualLock`/named-handle implementation before
  platform sign-off.

