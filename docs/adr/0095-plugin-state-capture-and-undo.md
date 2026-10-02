# ADR-0095: Keep live plug-in state capture out of user Undo

- Status: Accepted
- Date: 2026-10-02
- Extends: ADR-0094

## Context

Actual native GUI production with AU/VST3 instances reproduced a destructive Undo
interaction: changing a fader from −5 to −4.5 dB, followed by state capture during
save/autosave, made the next Undo undo the capture instead of the fader. The
capture's ordinary `LoadPluginPreset` batch also discarded an existing redo tail.
The loaded graph already contained that state; capture is persistence bookkeeping,
not a user request to load another preset.

## Decision

State capture uses a dedicated CommandBus maintenance transaction restricted to
`LoadPluginPreset` commands. Command validation, dry-run, structured diff and
permission checks still apply atomically. Manual Save applies this maintenance to
the live CommandBus, advances its revision and writes an audit entry to
`history.jsonl` with a unique history identifier, but does not append a user Undo
step or truncate redo. UI/AI/MCP do not gain a maintenance endpoint. Explicit
preset commands retain their ordinary Undo behavior.

Periodic Autosave applies successfully captured refs to a detached CommandBus
clone and serializes that projected project with the original live revision. It
does not mutate the live project, revision, retained history/cursor, redo tail,
or manual-save point, and it does not write the clone's maintenance audit entry
to `history.jsonl`. This keeps opaque vendor state available for recovery without
turning a recurring Autosave into a user-visible project edit. The clone uses
CommandBus copy-on-write; its history can detach when maintenance rebases matching
snapshots, while previously held live snapshots remain immutable.

Within the current per-instance preset segment, stored Undo/Redo snapshots whose
instance, old state reference, plug-in ID, stable slot, latency and media assignments
match are rebased to the captured reference. Instance UUID alone is insufficient:
ReplacePluginChain derives IDs from track/slot and may reuse one for a different
plug-in.
An explicit preset-load entry bounds the segment in either direction: its before
and after states remain exact, including a deliberate same-reference preset load.
Structural sharing is retained; older externally held snapshots stay immutable. CommandBus and EngineSnapshot share the retained history through an Arc. Clone and cursor-only Undo/Redo do not deep-copy the full history; commit and maintenance detach it on mutation.
The matching loaded graph is not reconstructed or reloaded during capture.

Capture proceeds per instance. An unavailable or failed instance retains its last
saved blob while arrangement and successful instances are persisted. Save status
exposes deferred (playback) and incomplete capture instead of claiming everything
is saved. Template creation and save-before-project-handoff require stopped,
complete capture; failure keeps the current project available.

Manual Save and Autosave return a capture outcome sequence assigned by the Service
when persistence completes. The facade stores capture flags and the manual-save
revision together under one lock, with separate sequence fences. An older reply
cannot clear a newer capture failure or move the manual commit point back. An
Autosave can only add deferred/incomplete warnings; a recovery-only capture that
differs from the committed manifest marks the project unsaved even when the
arrangement revision is unchanged. These warnings stay visible until a newer,
complete Manual Save commits the captured state. Autosave never advances the
manual commit point or clears a manual-save warning. Capture status is projected
independently of project revision; resync and full snapshots retain newer status
sequences even if replies arrive out of order.

Native parameter gestures use a Service-issued fence containing the parameter
epoch, explicit preset epoch, plug-in ID and processor identity. Unrelated
parameter/project edits remain valid; target edits, Undo/Redo ABA and processor
replacement invalidate a gesture. Capture maintenance does not advance the
explicit preset epoch.

Native editor callbacks preserve whether a gesture was explicit or synthesized
for a host that reports a bare value change. Explicit Begin/Perform/End gestures
commit at End. Synthetic values for the same parameter and unchanged target
fence coalesce with a 180 ms trailing window, capped at one second from the first
value; the latest value becomes one Undo entry. The supervisor holds the native
event-batch acknowledgement until each completed value is committed or safely
discarded. A superseded target epoch discards its stale held value without
restoring it over the newer processor. Queue overflow settles the oldest held
value first; failed settlement marks capture uncertain rather than claiming the
event was consumed.

Undo, Redo, and Manual Save ask native editor supervisors to flush completed
synthetic values before reading a history revision or capturing state. The
bounded request waits without holding the editor registry lock. An active
explicit gesture is not given a fabricated End: the GUI request is refused until
the plug-in closes it. The serialized EngineService also rejects Undo/Redo while
an editor event, active gesture, restore, or close boundary remains unsettled,
covering automation and races after the GUI preflight. Thus a late synthetic
commit cannot silently replace the history entry selected by an earlier Undo.
These host-side mappings are guarded by AU/VST3 callback contract probes; plug-ins
that emit no usable host callbacks remain opaque and are not assumed to expose
every internal edit.

Autosave envelopes optionally carry the BLAKE3 digest of the exact committed
manifest from which capture began. This recovery-only metadata is written in the
same atomic envelope as the snapshot; ordinary project saves omit it. Identical
recovery snapshots reuse the newest valid autosave generation when revision and
serialized bytes match exactly, preserving older recovery points. An Autosave may
therefore contain newer opaque plug-in state at the same arrangement revision.
Startup recovery offers that equal-revision snapshot only when the current
manifest is valid, ProjectId matches, decoded project differs, and the candidate's
base-manifest digest matches the current manifest. Missing legacy lineage or a
stale digest rejects equal-revision recovery, preventing a delayed capture from
being presented as extending a later manual save. Newer-revision autosaves retain
the existing recovery behavior. Lower revisions, different identities, and equal
identical projects remain ineligible. Recovery copy explains that this is a
project/plugin-state difference and does not advance the arrangement revision.
Opaque vendor blob differences are retained; this does not equate different
Kontakt state blobs or infer that a vendor has no internal edits.

## Consequences and limits

- The project schema and ordinary `LoadPluginPreset` command do not change.
- Audit history and interactive Undo history have different purposes. Manual Save
  maintenance is visible in the durable audit log, not in the current Undo stack;
  Autosave-only projection is recovery data and does not create a live audit event.
- Undoing an explicit preset boundary restores the exact historical preset,
  potentially replacing a live capture made after that preset. Ordinary fader,
  clip and note Undo within a segment retains the captured plug-in state.
- Failed capture does not prove that a vendor's internal edits were saved. Retry
  while stopped; previously persisted state is the recovery fallback.
- Recovery-only plugin blobs are recorded durably as GC candidates before their
  content is stored, covering a crash or failed autosave between blob creation and
  snapshot write. Startup GC runs only for a validated current project, after the
  recovery choice and while the process still owns the exclusive session lease,
  before engine/Undo construction. Candidates remain protected while referenced
  by the current manifest, any autosave, or the project backup. Otherwise the
  existing seven-day grace and a later committed revision are both required before
  deletion; malformed metadata fails closed without preventing project startup.
- Stopped AU/VST sandbox capture uses one bounded non-RT worker. It retains only
  per-instance sandbox handles; in-process CLAP capture stays on the owning Service
  thread with the same atomic capture reservation. Project queries and CommandBus edits can proceed while sandbox vendor state acquisition waits; native editor control requests still share the sandbox control lock and can wait for that vendor call.
- Capture and Play atomically exclude each other. Recording/count-in refuses capture
  overlap; a failed count-in start restores its metronome and transport position.
  Recording holds its atomic reservation until the input stops, including before Play. A capture never resumes playback by itself. Up to eight compatible Save/Autosave
  responders with the same current processor/descriptor set share one capture (including separate persistence destinations); changed processor sets or excess requests receive busy.
- Completion persists the latest arrangement. A blob is adopted only by its original
  descriptor and processor identity, with no intervening committed parameter/preset
  changes (including edit/Undo ABA) or native editor events/preview restores.
  Active, undrained, uncommitted, or uncertain native gestures make that instance incomplete. Draining the ring does not acknowledge an edit: the consumer acknowledges its publication sequence only after CommandBus commit or rollback. Host editor close publishes a WindowClosed boundary; the supervisor processes queued commits and rolls back incomplete gestures before acknowledging it. Ordinary close never rewrites all parameters from metadata defaults. Rollback uses explicit committed overrides only; missing prior values, overflow, malformed events, or events after the close boundary remain uncertain until the processor is recreated from persisted project/blob state. Closing or reopening that same processor cannot silently clear the uncertainty.
  Vendor UI changes which emit no host editor events remain opaque to this check.
- Shutdown cancels further instance acquisition and drains the accepted call before
  runtime teardown, persisting any completed capture result and answering pending callers. An already executing vendor call can
  still take its existing 90-second deadline; this change does not shorten it.

## Validation

Core regression tests cover fader Undo, existing redo tails, exact preset boundaries,
same-reference preset commands, permission rejection, and snapshot immutability.
Engine tests cover processor identity, per-instance failure, durable capture audit,
and missing-backend degradation. Barrier-based capture tests cover query/edit liveness,
coalesced Save/Autosave of the latest arrangement, stale edit/Undo rejection, panic,
transport exclusion, and bounded shutdown responders. Native GUI reproduction and recheck are recorded
in `docs/reports/2026-10-02-gui-production-audit.md`.


### Warm-open edit and write admission

A dirty check is insufficient while UI, native editor, or asynchronous work can
submit a later edit. Warm open first closes admission to new native windows, waits
for already admitted open operations, and closes/settles the registered sessions.
It then acquires a serialized Service edit gate. The gate is ordered after earlier
requests and rejects later project edits, Undo/Redo, previews, imports, plugin
gestures and other mutating requests. Transport uses the same atomic activity
reservation to stop playback and reject new play, seek, loop and recording actions;
Stop remains available. Recording, pending capture or an active transport mutation
prevents admission rather than being interrupted. Dirty-query failure aborts.

The edit gate permits the final explicit manual Save. Before session lock release,
a second serialized seal refuses any pending save capture and rejects subsequent
Save and Autosave as well. This prevents the old process from writing a manifest
after losing its session lease. Import admission closes before the Service freeze and dirty check. Accepted
asynchronous jobs are tracked from registration through handle attachment and
cancelled/joined; synchronous media, instrument-zone, recorded-take and consolidation
writers hold an RAII registration until their disk writes finish. Shutdown waits
for both kinds before lease release and rejects duplicate active job identifiers.
Cancel, recoverable failure and Save/seal failure release the gate with Service
acknowledgement before import and native admission are reopened. An unsuccessful
gate release keeps both admissions closed. Success and
fatal session loss retain both gates through process exit; the RAII guard has an
explicit retain-on-exit mode so its Drop cannot reopen admission.
Temporary handoff pauses and terminal runtime shutdown share the writer-drain
barrier but have distinct admission states. Terminal shutdown is irreversible:
a late Cancel or failure callback cannot reopen import or native admission after
teardown has drained accepted writers, even while the Service still answers thaw
requests during background-worker joins. Ordinary handoff cancellation can resume
admission only when terminal shutdown has not begun.

These are non-RT admission boundaries. They do not bypass CommandBus, change the
project schema or add a mutex/wait to the audio callback. Unit coverage includes
late edit rejection, final-save/seal ordering, pending-capture refusal, thaw after
cancel/failure, native in-flight open ordering and atomic transport admission.

## Recoverable vendor-state callback bursts (amendment, 2026-10-02)

Callbacks published while no native-editor consumer is attached are not user
gestures. The sandbox parent advances their bounded event stream without creating
parameter Commands and records that an authoritative opaque-state capture is
required. Attaching a consumer first absorbs this pre-session boundary; a cleanly
acknowledged `WindowClosed` boundary detaches it again. Explicit Begin/Perform/End
gestures observed while attached keep the commit, rollback, revision-fence, and
single-Undo guarantees above.

An event-ring overflow or a PerformEdit without a matching BeginEdit is treated as
an opaque vendor state transition, as produced by vendor preset loading. The
supervisor discards its incomplete parameter interpretation, does not restore
project overrides over the processor, and does not force-close the editor. It
acknowledges the drained stream as requiring authoritative capture. Other malformed
explicit gesture boundaries and failed restores retain their protected rollback and
close behavior.

Uncertainty from an acknowledged opaque transition is recoverable. At a drained,
gesture-free, restore-free boundary the parent may obtain a generation-fenced token,
read the complete vendor blob, revalidate the token, store the blob, and commit its
reference through the existing CommandBus maintenance transaction. That maintenance
`LoadPluginPreset` command explicitly clears the instance's persisted parameter
overrides in the same atomic draft and rebases the current Undo/Redo segment the
same way as the state reference. Only after that commit may the matching sandbox
token clear the recovery requirement; a later callback or restore keeps the save
incomplete.

This override removal is required by the verified load order: foreign processors
restore the opaque blob and then apply `EffectInstance.params`. Keeping a partial
callback-derived override would therefore overwrite the newly restored vendor
state. Ordinary explicit preset loads do not set the maintenance-only clear flag
and retain their previous behavior. The project schema is unchanged; older
serialized Commands deserialize the additive flag as false.

## Live VST3 preset and animated callback capture (amendment, 2026-10-03)

Massive X Bassy Circuit demonstrated that an explicit SDK Begin is not sufficient
evidence of a user gesture: its Animator opens Morpher X/Y gestures and sends
continuous Perform notifications without End. The old supervisor retained two
active gestures forever, made every Save incomplete, and could fail Close while
trying to roll back values with no committed override. A bare-value-only recovery
rule cannot handle this stream.

On Windows, the child message pump gives the VST3 adapter a thread-bound input
dispatch scope for real keyboard/pointer messages. Held physical input on the
foreground child UI thread also covers deferred vendor UI callbacks after
DispatchMessage returns; processing threads never call the Windows input APIs.
Begin without either input signal is an opaque vendor notification.
`restartComponent(kParamValuesChanged)` and
`kReloadComponent` mark the current input generation as a vendor transition:
Animator gestures started by that same preset-browser input are external too.
A subsequent input can start a user gesture, including on the animated parameter.
An already active user gesture stays protected across vendor restart/streaming
and must receive its own End and CommandBus acknowledgement. Bare values during
user input retain the existing synthetic coalescing/Undo path; bare vendor values
are opaque. Other platforms retain their existing input attribution.

The fixed sandbox mapping publishes separate protected and vendor sequences and
a bounded producer-side active-user count. Capture fences the protected sequence,
processor/descriptor identity, committed parameter/preset epochs and restore
revision. Vendor-only notifications can continue during `getState` and between
acquisition and maintenance commit without discarding the blob. This saves one
authoritative vendor snapshot, rather than requiring Animator to stop. The usual
stopped transport reservation and bounded vendor-state deadline still apply.
Later vendor changes remain eligible for the next capture. Protected event loss,
an active user gesture, unacknowledged user values, restore failure and malformed
user boundaries still block capture. Vendor-only ring loss is recoverable and does
not erase an active user Begin. Vendor notifications following WindowClosed do
not make Close fail; protected notifications still invalidate that boundary.

The existing CommandBus maintenance path commits the captured blob and clears
superseded parameter overrides atomically. No project schema or automation RPC
changes, direct state edits, audio-thread allocations/locks or new dependency are
introduced. Parent and sidecar must use the same extended mapping layout.

Input attribution is intentionally limited to host-observed native messages. An
accessibility or vendor-asynchronous change without such a message is persisted
as opaque state and is not promised a parameter Undo entry. The vendor's blob is
a sampled snapshot; it does not promise that an animation will stop changing
after Save. A vendor call can still use its existing 90-second deadline. Actual
sample loading remains separate from blob restoration: the first Massive X
offline pass was silent, while a later pass on the retained instance sounded.
