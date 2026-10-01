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
lifetime. Accessory policy alone did not prevent Codex identity inheritance when a raw
helper was launched. Distributed helpers additionally need their own agent app
bundle, as specified below, while retaining child-owned native windows.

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

## Input-event recovery for skipped blocks

Native workers (VST3, AU) process only the latest published input block. The
parameter and MIDI events of the blocks they skip used to be lost, and a lost
note-off leaves a voice sounding forever. Reading a skipped slot without a
generation check is worse than skipping it: the slot may already be emptied,
half-rewritten for the next lap, or hold a later generation that would then be
delivered twice.

Decision:

- Each input event slot carries its generation (shared layout, after the
  transport-info slots). Publishing sequence `s` invalidates the slot `s + 1`
  will use — generation 0, then counts emptied — *before* the parent's local
  sequence advances, and tags slot `s` only after its payload is written.
  Children validate the generation before and after copying, like the output
  ring, and discard a stale or mixed copy.
- A child replays the events of skipped blocks that are still intact (at most
  six behind the latest) at offset 0 in order, then the latest block's events at
  their offsets. Skipped parameter changes collapse to the last value per id.
  Skipped audio is not processed: an already late child must not take on more.
- Each child tracks the notes and sustain it has delivered. If any skipped block
  cannot be recovered, it releases all of them with explicit note-offs and
  sustain-off. CC 120/123 alone is insufficient because VST3 plug-ins receive
  CCs only through their controller mapping; incoming CC 120/123 also produce
  explicit note-offs for that channel. Releasing notes that were legitimately
  still held is accepted over leaving any voice stuck.
- Per block the bridge holds at most 256 MIDI events (the VST3 event list size).
  Releases are never dropped; one that does not fit is owed and sent first in
  the next block. Non-release events from skipped blocks yield room to the
  latest block; whatever still does not fit is dropped and counted.
- Recovered, lost and dropped counts are exposed through
  `SandboxGainChain::input_event_diagnostics`.

The layout grows, so parent and sidecar must again come from the same build. A
child refuses a shared-memory file shorter than its layout instead of faulting.
The deterministic tenant `builtin-test:dev.floatdaw.sandbox-midi-probe` consumes
events through the same collector and reports sounding voices as its output, so
the recovery is tested across a real process boundary with a stalled child.


## Deadline health, owned shutdown, and distributed helper identity

A cumulative underrun is diagnostic evidence of a missed deadline, not evidence
that a process stopped making progress. A fresh heartbeat keeps a live process
available after an isolated underrun; only process failure or heartbeat timeout
latches the unhealthy bypass. This removes the extra monitoring-period silence
that amplified a short miss. It does not claim that all native plug-ins meet every
RT deadline, and lifetime underrun counts remain visible.

Explicit runtime shutdown is serialized across callers. It stops imports and
owned periodic workers, stops/drops the audio backend, then joins the Service so
RT graphs, the separate offline graph/pool, and their children are released before
shutdown completes. The automation RPC acknowledges the shutdown request; process
exit and child inventory are checked separately. The session guard is closed only on successful shutdown. Drop
still releases resources, but deliberately leaves unclean-session recovery
semantics. A service shutdown failure remains a failure on later attempts.
The existing handoff rollback path still closes its session before spawning the
replacement; making handoff quiesce/restart transactional is separate work.

macOS distribution places a separately signed `FloatPluginHost.app` in
`Contents/Helpers`, with `com.floatdaw.plugin-host` and `LSUIElement=true`.
The helper has its own library-validation entitlement to load installed vendor
plug-ins. Tauri's outer app signature seals the already signed helper. The bundled
main executable chooses this helper automatically; explicit environment overrides
remain supported, while development executables use their matching Cargo profile
to avoid launching a stale release helper during debug tests.

Generated external binaries and the helper are referenced only by the generated
bundle configuration consumed by `npm run bundle`. Ordinary Cargo/CI builds do
not require generated packaging inputs in a fresh checkout. Ad-hoc packaging does
not establish notarization, Gatekeeper acceptance, or durable TCC consent.


Callback timing reports additionally identify `ArrivalInterval` versus
`ProcessingDuration`. The former measures backend scheduling gaps; it is not the
CPU cost of the callback. Backend summary publication uses a lifetime measurement
sequence, not the retained ring size, so monitoring continues after 4096 samples.
The total xrun metric still combines the relevant backend/processing/worker/media
failure counters; it is not a hardware-only diagnosis.


## GUI Service waits and editor polling (2026-10-01)

Tauri async commands must yield while waiting synchronously on the serialized
Service. Save, retry, edit, Undo/Redo and instance editor calls dispatch their
Facade operation to a blocking worker; authorization stays before dispatch and
CommandBus/revision fences stay inside the transaction. This frees the async
executor, not the Service itself: a long vendor state capture still serializes
subsequent Service requests.

Editor lifetime/meter checks use instance existence/revision queries without
copying all foreign metadata or polling every child's health. Editor state may
be omitted when both project revision and published graph generation match.
Graph generation invalidates a cache after retry even when project revision is
unchanged. It is runtime data, not a persisted schema change.

Proposal validation adopts only unchanged foreign processors; mutable built-in
processors are excluded so rejected drafts cannot change live DSP. The Service
regression checks processor identity and absence of a project commit.

macOS development GUI launches also need independent main/helper bundles. The
local launcher embeds frontend assets with `custom-protocol`, builds matching
sidecars, and signs the helper before the outer app. Profile helper discovery
validates a SHA-256 stamp of its pre-sign source against the current raw helper;
byte changes from codesign do not imply a stale build. Exact binary matching
remains a fallback for legacy unstamped copies. Neither ad-hoc local packaging
nor the stamp establishes notarization or durable TCC consent.

A scan reporting deadline does not cancel AU/CLAP discovery. Keep a single scan
worker and explain wait/restart when it times out; never reclaim its slot merely
by changing a scan ID, which would permit unbounded abandoned threads.

Validation: `docs/reports/2026-10-01-gui-plugin-performance-ux.md`.
