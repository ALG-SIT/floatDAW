# ADR-0091: A stopped transport renders the graph without the timeline

- Status: Accepted
- Date: 2026-09-19
- Owners: Float DAW maintainers

## Context

Phase 0090 added pad auditioning: clicking a drum pad plays it, so a person can
hear what they are editing without arranging a clip first. The command reached
the instrument correctly and returned success — and nothing was audible.

`RtProcessor::process` returned early while the transport was stopped:

```rust
if !self.transport.playing() {
    output.fill(0.0);
    return;
}
```

So nothing a person does outside the timeline could ever be heard unless they
first started playback. That affects more than drum pads: live MIDI input, a
held note from a controller, a parameter preview gesture and the tail of a note
that was ringing when the transport stopped were all silenced the same way.

The constraint is that the RT callback must stay allocation- and lock-free, and
that a stopped transport must not advance position, sound clips, fire the
metronome, or run note chase.

## Decision

While the transport is stopped the graph **still renders**, with the timeline's
own contribution suppressed.

`CompiledGraph` carries a `timeline_idle` flag, set by the runtime each callback
in the same way `note_chase_enabled` already is. When it is set, each track's
render path skips exactly two things — clip audio and timeline-driven MIDI
dispatch — and runs everything else: instrument voices, the effect chain,
automation at the parked playhead, and metering.

The runtime's stopped path therefore activates the published graph as usual and
renders one block at the current position, with no position advance, no loop
handling, no metronome and no declick transition bookkeeping.

## Consequences

Positive:

- A pad audition, a live note and a preview gesture are audible with the
  transport parked, which is what every DAW does and what the feature needs.
- A note ringing when the transport stops decays instead of being cut off.
- Automation still positions parameters at the playhead while stopped, so what
  is heard matches where the playhead is.

Negative and follow-up:

- The audio graph now runs continuously rather than only during playback, so a
  heavy project costs CPU while stopped. This is the standard trade-off for live
  monitoring, but a future "sleep when nothing has sounded for N seconds" would
  reclaim it.
- Offline render and the worker pool paths read the same flag; they leave it
  clear, so nothing about deterministic rendering changes.

## Alternatives Considered

**Require the transport to be rolling to audition.** Cheapest, and rejected: a
drum machine you can only hear by arranging a clip first is not usable for sound
design, which is the whole point of the pads.

**Render the instrument outside the graph for auditions.** Rejected: the pad
would be heard without its own effect chain, track gain or pan, so it would not
sound like the instrument the person is editing.

**Start and stop the graph around each audition.** Rejected: a graph swap per
hit is exactly the kind of non-deterministic work the RT boundary exists to keep
out, and tails would still be cut at the end of every audition.
