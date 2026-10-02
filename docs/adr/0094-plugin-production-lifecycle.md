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

The 2026-10-03 [ADR-0098 amendment](0098-offline-foreign-plugin-preparation.md)
adds bounded wall-time preparation for cold foreign processors and explicit
loading uncertainty warnings. VST3 per-render resets keep component activation
and state, cycling only processing; actual component restart requests retain
their lifecycle path.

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

## Committed foreign processor reuse (2026-10-02)

Pure proposal compilation may reuse only unchanged foreign processors and never
apply mutable parameters. A committed edit, Undo or Redo may additionally reuse a
foreign instance with the same plug-in ID, stable slot, state blob, latency, media,
sample rate, block size and parameter key set. Parameter values are applied only
after publication; enabled state belongs to the new graph. Active foreign
automation alone does not invalidate an unchanged instance. Mutable built-in
processors keep their stricter adoption rules.

If a foreign parameter queue refuses a committed update, omit only those failed
instances from the pool and rebuild them from committed state. Do not relabel an
old chain with new project metadata, and retain unaffected instance identity.
Regression tests fill all 256 queue slots and verify both the fallback and
unaffected processors. This avoids silent committed-value loss while preserving
the sandbox failure boundary.

## Park VST3 editor windows between opens (2026-10-02)

On macOS, each VST3 sandbox child retains at most one editor view and its
window after first open. A user close, titlebar close, or Cmd-W is a logical
close: titlebar requests are deferred to the child loop, which orders the window
out, marks the editor hidden, and publishes the normal synchronous
`WindowClosed` gesture boundary. Reopening shows the same attached view. The
child calls `IPlugView::removed()` only during shutdown, before dropping the
window and view. This avoids repeatedly destroying vendor GPU renderers on
close, which reproduced a renderer teardown hang with installed Vital even
after correcting the host's view/window destruction order.

The VST3 host lifecycle is: create the `IPlugView`; create and install the
child-owned, window-backed content view; install `IPlugFrame` with `setFrame`;
then call `attached`. On final teardown, call `removed()` while the parent
window remains alive; deactivate the host resize callback context; call
`setFrame(nullptr)` and release the host frame; then drop the native window and
view. Failed attach/show paths also remove the view and clear the frame before
releasing their window. Frame callbacks verify the originating view and reject
invalid dimensions before resizing. These steps keep the callback context and
parent window valid for the plug-in's lifecycle callbacks.

The sandbox health transition to `IntentionallyClosed` is terminal for that
shutdown. A concurrent worker/main-loop failure may change health from
`Available` to `Crashed`, but must not overwrite an already intentional close.
This preserves the distinction between an owned shutdown and an unexpected
helper failure.

Parking avoids the reproduced per-close teardown path, but retains the vendor
editor's memory while hidden. In the installed Vital resource sample, the
parked helper retained 407,344 KiB RSS versus 201,632 KiB before opening, a
difference of 205,712 KiB (about 201 MiB, or 211 MB decimal). Over separate
10-second idle samples, helper CPU time was 0.49 s parked-hidden versus 0.40 s
never-open; the visible phase used 2.95 s. These are CPU-time and RSS samples,
not GPU measurements, and do not establish memory impact for other plug-ins.
No-delay installed-Vital open/close stress passed twice for 30 cycles, and
three fresh-child immediate close/shutdown checks exited normally. The
successful run's raw console and `ps` logs were not retained; the measurements
are recorded in `docs/reports/2026-10-02-gui-production-audit.md` and should not
be treated as independently reproduced here. A periodic approximately 490 ms
close-latency cluster remains unexplained. Fresh bundled-GUI validation is
still required.

References: Steinberg's [`IPlugView::removed()` contract](https://github.com/steinbergmedia/vst3_pluginterfaces/blob/master/gui/iplugview.h#L1016-L1020)
and JUCE's [`setFrame` / `removed` / `setFrame(nullptr)` order](https://github.com/juce-framework/JUCE/blob/master/modules/juce_audio_processors/format_types/juce_VST3PluginFormat.cpp#L1856-L1918).


## Preview render scheduling and device buffers (2026-10-02)

Preview renders capture immutable project/media/compiler snapshots on Service and
run on a single bounded offline worker. One queued job is allowed; further jobs
return structured busy. Draft validation remains on Service. The worker owns its
snapshots and uses the existing independent offline graph/cache; it never borrows
RT processors. Accepted jobs drain before Service teardown, and worker failure
responds explicitly. This releases edit/query scheduling while preserving render
isolation. Vendor live-state capture still serializes on Service.

Before constructing output callbacks and sandbox block storage, the CPAL adapter
selects the same device/rate/channel/sample format as stream creation and bounds
the requested frames to its reported range. Desktop status exposes the adjusted
nominal size; user preferences retain the requested value for other devices.
Input configuration also respects the selected range. Actual host callback sizes
may differ, so existing preallocated conversion/chunking guards remain necessary.

## AU document state の契約追補（2026-10-02）

AU の `state` / `set_state` はproject snapshotの保存・復元に使うため、
`kAudioUnitProperty_ClassInfoFromDocument` (50) を先に試し、未実装/エラー時は
従来の `ClassInfo` (0) へfallbackする。取得成功時のみ返されたCFPropertyListの
所有権を扱う。設定時は一個のparse済みproperty listを両試行で利用し、最終的に一度releaseする。
成功したdocument取得がnullのときもlegacyへfallbackし、legacyの空state扱いは維持する。

明示的な `.aupreset` ファイル読み込みを将来追加する場合は、project復元とは区別し、
preset-scoped `ClassInfo` を選ぶ必要がある。現状のsandbox loadはproject state blobの復元。
blob形式/schemaは変更せず、既存blobも読み込む。これはRaum停止の原因確定や解決宣言ではない。

根拠: [Apple ClassInfoFromDocument](https://developer.apple.com/documentation/audiotoolbox/kaudiounitproperty_classinfofromdocument)。

## Primary API references checked during the GUI audit

- Apple documents [ClassInfoFromDocument](https://developer.apple.com/documentation/audiotoolbox/kaudiounitproperty_classinfofromdocument)
  as the preferred document restore property, falling back to ClassInfo on unsupported/error.
  [fullStateForDocument](https://developer.apple.com/documentation/audiotoolbox/auaudiounit/fullstatefordocument)
  describes the corresponding document snapshot and its AUv2 bridge. This supports the
  document-state preference; it does not establish the cause of a vendor state-save hang.
- CPAL's [BufferSize contract](https://docs.rs/cpal/latest/cpal/enum.BufferSize.html)
  treats Fixed as a request and permits host/device callback variation. This audit
  measures frames at the callback and projects them through the existing adapter;
  it does not infer actual size from the requested configuration.

## AU render clock and retained MIDI ownership (2026-10-02)

The AU render timestamp and project transport position have different lifetimes.
The project position may stop or seek backwards; the AU render clock advances by
the processed frame count on every callback, including stopped tail/audition
processing. All output buses in one render cycle receive the same timestamp,
then the render clock advances once. Vendor transport callbacks continue to
receive the actual project position and playing state. This follows Apple's
[AudioUnitRender contract](https://developer.apple.com/documentation/audiotoolbox/audiounitrender%28_%3A_%3A_%3A_%3A_%3A_%3A%29?language=objc).
Resetting the render timestamp to a parked transport position caused a fresh
22-instance production project to repeat an identical 512-frame buffer after
Stop. With separate clocks, the same native project decayed to exact silence;
the before/after audio and measurement conditions are in the GUI audit report.

Timeline note/sustain ownership also follows a retained foreign processor,
rather than a compiled graph generation. The compiler pool adopts a fixed-size
atomic MIDI ledger together with the processor. Otherwise deleting a held note
could remove its key from the new graph before its voice was released. Stop and
discontinuity release explicit channel/key NoteOffs and sustain-off; queue
rejection retains ownership and retries. External timeline dispatch remains
gated while discontinuity releases are pending, then chases the current timeline
once. Live audition is not added to the timeline-owned ledger.

The VST3 native frame exported C ABI uses `(view, context, callback)` on both
sides. The boundary contract test creates a frame through the exported function
and verifies view identity and callback context, so a reversed pointer order
cannot pass solely through a direct C++ constructor test.

## AU callback ABI and explicit transport relocation (2026-10-02)

HostCallbackInfo field order and transport v1/v2 signatures follow the installed Apple SDK, verified by an Objective-C++ offsetof/sizeof and actual SDK callback invocation probe. Version 1 has no recording output. Callback readers use bounded atomic snapshots; a writer overlap returns CannotDoInCurrentContext (-10863), without inventing tempo/position values or consuming a pending transport change.

The sandbox transport block carries cycle start/end in quarter-note beats and an engine-owned timeline epoch. The engine increments the epoch for explicit seek, a stop edge (including Stop→Play between callbacks), and each loop wrap. A child skipping stale audio blocks does not increment it. AU transport changed compares this epoch and playback/record/cycle state rather than inferring relocation from a missing sample block. The AU render timestamp still advances independently of the parked project timeline.

This internal shared-memory layout grows from64 to88 bytes; parent and all plugin helpers must be rebuilt and deployed together. The GUI launcher’s four-binary source fingerprint check enforces the matching build for development launches. Native acceptance must use that matching build rather than reusing a helper from an earlier app.

### Transport snapshot contention and editor state capture

The shared transport snapshot is optional when its bounded seqlock read overlaps a writer. AU/VST3 child workers skip publication for that block rather than sending invented tempo, beat, loop bounds, or timeline epoch to a vendor. This retains the existing parent underrun path. The normal snapshot remains allocation-free and bounded.

Inline stopped graph capture follows the same editor boundary as the asynchronous capture worker: acquire a settled-editor token before vendor state retrieval, and verify that the token is current afterward. An unsettled or changed editor boundary preserves the old blob and reports incomplete capture. A Play-to-Stop transition between save dispatch and capture cannot bypass this check.
