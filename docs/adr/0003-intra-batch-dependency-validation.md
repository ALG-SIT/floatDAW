# ADR-0003: Intra-Batch Dependency Validation

- Status: Accepted
- Date: 2026-06-11
- Owners: Float DAW maintainers

## Context

v3 §4 describes `validate_all` against one base snapshot followed by sequential
`dry_run_apply`. Taken literally, complete reference validation in `validate_all` rejects
a later command that refers to an entity created by an earlier command in the same
batch. The common AI operation `AddTrack` followed by `AddClip` therefore cannot be
expressed as one transaction and one undo unit.

This conflicts with the v2 §3.2 design intent that a batch is the basic unit of AI
editing. Splitting dependent operations into separate batches would expose partial state,
weaken one-step undo, and complicate proposal explanations.

## Decision

Stage 1 `validate_all` validates:

- command availability for the requested apply mode;
- non-empty batch and command labels;
- command-local structural validity, including finite numeric values, non-negative typed
  durations, and internally valid clip content.

Stage 1 does not validate references to project entities or uniqueness against project
state.

During `dry_run_apply`, commands are processed in order. `Command[i]` is fully validated
against the draft produced by `Command[0..i]` and is applied only after that validation
succeeds.

The all-or-nothing guarantee is unchanged. The draft is structurally shared but detached
from the committed `Project`; any validation or apply error discards it without changing
the project, revision, history, history cursor, or next history identifier.

## Consequences

- `AddTrack` followed by `AddClip` targeting that track works as one batch and one undo
  unit.
- Later commands can depend on any valid state established by earlier commands.
- Duplicate IDs and missing references are reported at the exact sequential command that
  fails.
- Availability and malformed self-contained values still fail before draft construction.
- `CommandImpl::validate` continues to perform complete validation against a supplied
  project snapshot; only CommandBus stage 1 uses the narrower structural validator.
- Tests for partial application must assert complete bus equality after a failure under
  the sequential semantics.

## Alternatives Considered

- Keep complete base-snapshot validation and require callers to split dependent work into
  multiple batches. Rejected because it breaks the basic AI transaction and undo model.
- Predeclare all entities created by a batch and resolve references in a separate symbol
  table. Rejected because it duplicates project semantics and becomes complex for delete,
  move, split, and future plugin-chain commands.
- Apply commands directly and roll back on failure. Rejected because exact rollback is
  more fragile than discarding an immutable draft and would weaken the existing
  all-or-nothing proof.
