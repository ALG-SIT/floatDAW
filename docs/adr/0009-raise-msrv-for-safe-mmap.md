# ADR-0009: Raise the Workspace MSRV to Rust 1.89

- Status: Accepted
- Date: 2026-06-12
- Owners: Float DAW maintainers

## Context

Phase 2 adopted `mmap-guard 0.2.0` for read-only proxy mapping. That release requires
Rust 1.89, while the workspace still declared Rust 1.85. The project therefore advertised
an MSRV at which its resolved dependency graph could not build.

Phase 3 must either raise the workspace MSRV or replace `mmap-guard` with another safe
mapping abstraction. Float DAW forbids unsafe code in workspace crates, so an in-tree mmap
wrapper would require a separately audited unsafe dependency or duplicate an existing
abstraction.

## Decision

Raise `workspace.package.rust-version` from 1.85 to 1.89.

Keep `mmap-guard 0.2.0` as the isolated safe mapping abstraction. CI and release builders
must use Rust 1.89 or newer.

## Consequences

- The manifest now matches the minimum version required by the resolved production
  dependency graph.
- Float DAW retains the existing mmap streaming implementation and its RT behavior.
- Rust 1.85 through 1.88 are no longer supported.
- A future MSRV reduction requires replacing or downgrading every dependency that exceeds
  the target and proving the full workspace on that toolchain.

## Alternatives Considered

- Replace `mmap-guard` with a custom safe wrapper. Rejected because the workspace forbids
  unsafe code and a new wrapper would increase security and portability review scope.
- Pin an older mapping crate release. Rejected because no already-validated replacement
  was present in the repository, and changing the Phase 2 streaming implementation solely
  to preserve an inaccurate manifest declaration adds regression risk without user value.
