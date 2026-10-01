# ADR-0094: Preserve loaded plug-in instances during song production

- Status: Accepted
- Date: 2026-10-01

## Context

A 15-Kontakt AU/VST3 song exposed a shared persistence/runtime failure. Autosave
stopped the transport, captured each instrument, then applied those captured
blobs through the normal preset-load path. That rebuilt every instrument. A
90-second CPAL capture reached only 73.488 seconds of project time, while xrun
remained zero and sandbox children temporarily doubled from 15 to 30. Collection
of retired graphs also required another explicit control-side operation.

## Decision

Captured live state still commits through CommandBus, but its internal persistence
path does not reload the same state into the running graph. Normal preset loading
continues to validate/compile before committing. Background saves during playback
retain the latest saved plug-in blobs and defer expensive state capture; MIDI,
arrangement, and mixer edits are still persisted. Save again while stopped to
capture edits made inside a vendor editor. Save failure of one unavailable
instrument preserves its last saved blob without blocking the entire project.

Retry accepts an optional instance ID and preserves healthy instances. The Service
collects retired graphs periodically off the audio callback, including when there
are no new commands. Child processes exit after parent loss; their AppKit activation
policy is Accessory before vendor initialization and remains so throughout their
lifetime. This keeps helper processes out of the Dock while retaining child-owned
native windows.

Offline rendering owns a separate serialized graph, never sharing its processors
with real-time playback. Loaded foreign instances can be retained for subsequent
renders. Each pass rebuilds graph-local staging/FIFOs while retaining foreign
processors; render-local DSP/MIDI state must be reset before rendering a new
range. Unhealthy startup has a bounded wait and explicit failure. A fresh heartbeat
alone does not prove a proprietary library has finished loading samples; installed
instrument audio verification remains a separate acceptance condition.

Notes and controller events carry zero-based MIDI channels, defaulting to zero for
existing files. Schema 10 adds Program Change (values 0 through 127) and per-event
channels; schema 9 and older supported files migrate with channel zero. Host musical
time is derived from the canonical TempoMap/MeterMap and published per block, with
playing cleared when stopped. AU host callbacks and sandbox ring payloads use
bounded atomic snapshots, without locks or allocation on the processing path.

## Consequences and limits

- Foreign instances remain isolated in per-instance processes (ADR-0015).
- First-time instrument loading still has a cost; startup concurrency is bounded.
- Saved projects upgrade to schema 10. Older application versions must reject
  them rather than misread Program Change. Preserve an original project copy
  before upgrading; channel-less schema-9 files remain readable by this version.
- The current sandbox transport ABI conveys cycling state but not cycle bounds.
  Plug-in cycle-range callbacks remain a known limitation.
- macOS access consent depends on app code identity. An ad-hoc signature uses a
  build-specific cdhash requirement; rebuilding can require consent again. A
  complete consistently signed app and its sidecars must be distributed together.
  Replacing a binary inside a signed app invalidates its resource seal.
- A slow-startup message names drive consent and sample loading as possible causes;
  it does not claim to have detected TCC denial.

## Validation

Evidence and unverified limitations are recorded in
`docs/reports/2026-10-01-plugin-song-production-issues.md`. Actual native window
behavior, installed Kontakt audio, child cleanup, and wall-clock/transport agreement
must be checked independently of compilation and unit tests.

## Output-ring validity correction

A completed global output sequence does not prove that every earlier ring slot
was generated: native workers can skip intermediate input sequences when late.
Each output slot therefore publishes its exact generation only after all payload
writes, and invalidates the tag before reuse. Readers verify the generation before
and after copying with bounded atomic ordering and discard stale/mixed output.
The tag uses unused transport-slot bytes; parent and sidecar must be updated
together. A helper from an older build does not publish the tag and its output
is rejected rather than read as valid.

Sandbox underrun counts are surfaced separately from device xruns. Neither a
healthy process nor zero device xruns proves that plug-in output met its deadline.
Song delivery uses the offline path, which waits for generated output; RT captures
require a separate output-continuity check.
