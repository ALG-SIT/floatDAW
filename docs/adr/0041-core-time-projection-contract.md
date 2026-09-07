# ADR 0041: Core-owned time and meter projection contract

Status: Accepted
Date: 2026-09-07

## Decision

`float-core` remains the authority for persisted and command-side `BeatTick`/`SampleTime`, tempo,
and meter behavior. Desktop state projects the complete anchored tempo and meter segments to the UI.
TypeScript may perform pure display and pointer projection only from those anchors; it must not invent
a second tempo/meter source or assume 4/4.

The desktop projection follows these Core rules:

- `TICKS_PER_QUARTER` is 960,000 and is covered by a cross-language boundary test.
- Tempo segments use their Core-provided `start_beat` and `start_sample`; conversion is piecewise
  constant and boundary-roundtrips to the sample/tick precision represented by JSON numbers.
- Meter denominator defines beat ticks as `TPQ * 4 / denominator`; numerator defines a bar.
- Every meter-change anchor starts a new bar, including when it interrupts a nominal prior bar.
- Musical clip duration resolves its end from `start_beat + len`, never by converting `len` at zero.
- Absolute clip-local display first converts the absolute clip start through the same tempo anchors.

Core command validation and offline export never consume a UI-computed time as an authority without
normal Command validation. `renderer.test.ts` contains 3/4, 6/8, tempo-boundary, and roundtrip
fixtures; Core owns the corresponding model tests. New curves or non-integral meter divisions require
updating both fixture sets in the same change.

## Consequences

Timeline and piano-roll grid code receives `meter_segments` in `DesktopStateView`. Ad-hoc constants
such as four quarter notes per bar are invalid outside explicit 4/4 fallback display. If a future UI
needs precision beyond the projection contract, add a bounded Core query rather than extending an
independent formula.
