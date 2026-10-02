# ADR-0096: Host-resolved instrument validation and automation exit visibility

- Status: Accepted
- Date: 2026-10-02

## Context

Core recognizes built-in instrument IDs but cannot discover native plug-ins.
RPC and AI could therefore insert a VST3 instrument after Float Synth even though
the UI replaces the instrument slot. Native editor state also exposed the VST3
class ID as its title. Automation shutdown discarded unsaved edits silently.

## Decision

CommandBus retains host-supplied instrument identities as runtime validation
metadata. Core has no scanner, filesystem access, or plug-in dependency. The
Service records roles from verified current VST3 scan metadata and the compiled
graph's sandbox READY `is_instrument`
response (shared by VST3 and AU), including initial project compilation. MIDI
acceptance alone is not instrument evidence: MIDI effects can accept MIDI too.
After compiling a draft, Service registers newly resolved identities and asks
Core to revalidate before either returning a proposal or committing/publishing.
Insertion of a second instrument and replacement with multiple instruments are
rejected with `MultipleInstruments`. Actors explicitly replace via an atomic
remove/insert batch or `ReplacePluginChain`; the host never silently deletes an
existing instrument. Enabled/bypassed instruments still occupy the slot.

Resolution metadata is not accepted from command JSON or model output. Command,
capability, Tool API and project schemas remain unchanged. ProposeOnly does not
gain execution rights. Adoption revalidates the draft through CommandBus.
Roles survive Undo/Redo in the running bus; history restores exact snapshots.
Unknown/unavailable processors retain standalone degrade behavior; an absent
processor cannot supply READY evidence. A structural edit leaving a known
instrument alongside a native plug-in of unresolved role is rejected with
`PluginRoleUnresolved`, unless verified catalog metadata proves its role. This
prevents scanner/load failure from bypassing the instrument constraint. Effects
and MIDI effects are also registered as host-resolved validation metadata.
Recovery/retry may reveal a legacy
conflict, which is reported rather than making the project unloadable.

Existing invalid chains are preserved on load and exposed through `load_notice`
in desktop/RPC state. Unrelated edits and removing/replacing instruments remain
possible; adding another known instrument is rejected. No schema migration or
silent destructive repair is performed. These warnings depend on available
host role evidence; unavailable plug-ins cannot be reliably classified.

User-visible native names use verified current scan-cache product metadata, then
the bundle stem, then a backend label. Opaque IDs and raw paths are not editor
titles. Metadata reads and draft compilation are control-side operations; no RT
callback, processing-thread work, shared-memory layout, or unsafe code changes.

Automation `shutdown` still exits without saving or prompting. Its additive
response reports `unsaved_changes_discarded`, `recovery_location_kind` (currently
`project_autosave`) and `autosave_available`, while retaining `shutting_down`.
The dirty flag describes the snapshot at request time; pending/concurrent edits
or vendor editor state not yet captured are not a durable recovery guarantee.
`autosave_available` means a valid existing generation, not that it includes all
discarded changes. Shutdown does not create a final autosave. A clean-exit marker
does not automatically cause next boot to recover that generation.

## Validation

Pure Core regressions cover native backend identities, atomic rejection, proposal
validation, late resolution, replacement, effects, Undo/Redo and legacy repair.
Desktop automation tests cover SDK instrument insertion, editor names, legacy
load, and clean/dirty shutdown responses. Installed plug-in headless checks and
quality-gate results are recorded in the task verification report.
