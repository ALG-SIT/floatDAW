# ADR-0001: TempoMap Continuity Validation

- Status: Accepted
- Date: 2026-06-11
- Owners: Float DAW maintainers

## Context

`TempoMap` persists a sample anchor for each tempo segment so conversion error remains
local to that segment. Without constructor validation, an origin offset, gap, overlap, or
ambiguous mapping can be represented even when every individual segment is otherwise
valid.

## Decision

`TempoMap::new` requires the first segment to start at beat 0 and sample 0.

For every later segment, `start_sample` must equal the previous segment's canonical
beat-to-sample conversion evaluated at the later segment's `start_beat`. The comparison
uses the same Rust conversion and rounding rules as normal timeline conversion.

Deserialization applies the same validation.

## Consequences

- Every accepted tempo map has one continuous mapping from the project origin.
- Persisted segment anchors cannot silently introduce gaps or overlaps.
- Importers and editing commands must recompute downstream sample anchors after tempo
  changes.
- Intentionally discontinuous time maps require a different model rather than bypassing
  this validation.

## Alternatives Considered

- Accept arbitrary persisted anchors and trust callers. Rejected because invalid mappings
  would fail later and different call sites could interpret boundaries differently.
- Store only beat anchors and recompute all sample anchors. Rejected because the design
  intentionally persists sample anchors to contain rounding error per segment.

