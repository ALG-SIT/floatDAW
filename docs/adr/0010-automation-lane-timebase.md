# ADR-0010: Automation Timebase Is Selected Per Lane

- Status: Accepted
- Date: 2026-06-12
- Owners: Float DAW maintainers

## Context

Automation must support musical moves that follow tempo and sample-accurate effect changes
that remain fixed on the audio timeline. Making every lane musical loses exact placement;
making every lane absolute makes normal mix automation drift away from bars and beats.

## Decision

Every `AutomationLane` stores `AutomationTimebase::Musical` or
`AutomationTimebase::AbsoluteSample`.

- Musical lanes store `ClipPlacement::Musical` points and resolve them through the canonical
  `TempoMap` once when compiling RT events.
- Absolute lanes store `ClipPlacement::Absolute` points and retain exact project samples.
- A lane may not mix point domains.
- Plug-in events reaching RT and CLAP always use block-local sample offsets regardless of the
  persisted lane timebase.
- An active lane controls its parameter. Manual touch is temporary; permanent manual changes
  require writing an automation point or suspending the lane.

## Consequences

Tempo edits have explicit, testable behavior per lane. Sample-accurate automation remains
possible without duplicating beat/sample conversion outside `float-core`.

