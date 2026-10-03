# Float DAW UI/UX Full Integration Design

## Purpose

This document turns `float-daw-ui-ux-integration-guide.md` into implementation
boundaries for the existing Float architecture. The timeline remains the primary
workspace. Beginner-facing controls are projections of normal project commands,
not a second project model.

## Non-negotiable invariants

- `CommandBus` remains the only owner of project mutation, revision, and undo/redo.
- Every edit is validated, dry-run, diffed, permission-checked, and committed atomically.
- Existing `Batch { label, commands }` and `Command` serialization stay compatible.
- UI, keyboard, MIDI, AI, MCP, and macro entry points record their source while using
  the same command transaction path.
- Preconditions in the Action Registry are discovery hints. Command validation and
  dry-run remain authoritative.
- AI drafts are tied to a base revision. A newer committed revision makes pending
  drafts outdated; outdated drafts cannot be adopted without a new validated draft.
- Draft-only rendering never publishes a graph to the realtime audio path.
- The existing revision-listener fencing and `drafts_changed` event behavior remain intact.

## Shared Action model

`float-core` owns the source, risk, scope, discoverability, precondition, definition,
and stable Action ID types. The registry contains one definition for every published
`CommandKind`; composite UI operations may use their own stable Action ID.

`ApplyContext` adds source and optional Action ID metadata. Existing constructors infer
`ui` for a human actor and `ai` for an AI actor, so old callers remain source-correct.
Entry points with more precise knowledge override the source explicitly.

Each history entry records:

- source and Action ID;
- named undo label;
- base and resulting snapshot IDs (the corresponding project revisions);
- the normal actor, commands, structured diff, timestamp, and undo snapshot.

The public action result is an additive view of the same commit. Existing commit views
remain supported.

## AI draft model

The existing string-valued draft lifecycle is extended, not reshaped. Pending,
adopted, rejected, and expired remain wire-compatible; outdated, failed, and cancelled
are additive. Execution progress is a separate nine-value status:

`queued → preparing → processing → preview_available → applying → applied`, with
`failed`, `cancelled`, and `outdated` terminal states.

A draft exposes editable plan steps, scope summary, failure reason, and execution
status. Plan steps refer to command indices. Disabling steps or changing strength
creates and validates a new draft rather than mutating the command batch in place.
Retry also creates a new draft. Cancellation never commits.

## UI projection

- Initial empty projects show a purpose-based start surface and direct first-sound actions.
- The left rail is an Add surface: recording, loops, instruments, files, and recents.
- The right inspector follows the actual selection and offers Basic/Detail projections.
- Brightness, presence, width, and space map to built-in effect parameters through a
  normal atomic batch; detailed effect controls edit the same stored values.
- The AI dock always shows its target. Expanded AI UI exposes editable plan, status,
  before/after facts, warnings, preview, apply, retry, cancel, and Undo.
- Friendly and technical terminology are two labels over the same data and actions.

## App-level data

Loop-library folders and terminology preference are application settings, not project
schema. A public serializable `LoopEntry` represents indexed audio. Adding a loop uses
the ordinary media import pipeline and project `MediaAsset` model.

## Accessibility and motion

Transport, Add, track headers, timeline, inspector, device chain, mixer, AI dock, and
AI plan/history are explicit focus regions. Custom knobs expose slider semantics and
the full arrow/Page/Home/End keyboard contract. Tabs and dialogs follow ARIA patterns,
including focus containment and restoration. State changes use meaningful live-region
announcements.

Motion uses the guide tokens (0/120/160/220 ms). Selection and transport state are
instant; direct manipulation has no inertia or bounce. Reduced Motion replaces spatial
movement with a 120 ms opacity transition or an instant change.

## Acceptance

1. Every `COMMAND_KINDS` item has exactly one registry definition.
2. UI, keyboard, AI, and MCP paths produce history with the correct source.
3. Action results identify base/result snapshots, changed entities, named undo, and warnings.
4. A commit marks older pending drafts outdated and outdated adoption is rejected.
5. Plan pruning/retry/cancel produces valid lifecycle transitions without partial apply.
6. First sound is reachable directly from an empty project by record, import, or loop.
7. Abstract controls and detail controls round-trip through the same effect state.
8. Core, tools, desktop Rust tests, TypeScript tests/typecheck, and production build pass.


## Song Map workspace

The default workspace projects real markers into navigable song sections, with clip
extents in the overview and the arrangement as the primary editing surface. Section
navigation only changes the viewport; adding a section uses `add_marker` through the
existing CommandBus. An empty project has no fabricated sections. Shared tempo and
meter projections define section labels and boundaries, including coincident markers.

Library and contextual assistance open on demand without resizing the arrangement.
The lower dock exposes the selected clip, MIDI editor, mixer and device chain. Its
read-only source-content preview uses actual peaks/notes; processing controls continue
to issue existing commands. The lower editor starts at 280px, preserves its resized
height across tabs, and collapses with its header button or Cmd/Ctrl+J. Small windows
retain arrangement space instead of automatically maximizing Piano Roll.
Velocity and CC/Pitch Bend lanes start collapsed, with independent toolbar toggles
that return their space to the note grid. Device
pickers open as anchored overlays; routine mixer controls remain visible while sends
expand on demand. Arrangement scrolling uses native scrollbars with transient thumbs.
See `docs/reports/2026-10-03-workspace-ux.md`,
`docs/reports/2026-09-13-song-map-interface.md` and root `design-qa.md`
for behavior, validation evidence and explicit platform limitations.

## Shared light theme and rotary controls (2026-09-13)

`theme.css` owns surface, text, line, accent and semantic status colors across settings,
menus, dialogs, inspectors and canvas analysis. Canvas renderers read the same CSS
properties. Physical piano keys and user track colors retain their meaning.

Track gain/pan, effect/synth parameters, clip gain and metronome volume use native
range semantics with a rotary face and editable numeric readout. Vertical drag and
Shift precision keep compact controls useful; wheel scrolling never changes values.
A release creates one command, cancellation restores the initial value, and finished
track drafts stop masking authoritative state so Undo remains visible. Vertical mixer
faders and timeline navigation retain their original forms for comparison/navigation.
See `docs/reports/2026-09-13-theme-and-knob-audit.md` for coverage and limitations.


## Library, inspector and transport refinement (2026-10-03 follow-up)

The library and inspector remain separate, on-demand surfaces because they serve
sources and selection respectively. The library has functional Add / Project / Loops
tabs, a shared category search and one entry point for each add action. Project
contains actual tracks and recently previewed files. Inactive Favorites and Recent
shortcuts and the duplicate import footer are removed. The instrument catalog is a
portal overlay: opening it cannot change the library geometry. It repositions when
the window resizes and dismisses on Escape, outside focus/pointer or anchor scrolling.

The inspector edits track gain/pan and clip gain through the existing CommandBus;
failed edits restore the authoritative values. Sound-character controls are optional
and collapsed, with one route to full device/clip editing in the lower dock. Its
redundant Basic/Detail explanatory tabs are removed. Same-track effect edits and Undo
refresh the sound-character projection. The mixer explicitly fills the lower dock,
so increasing its height lengthens faders and meters instead of leaving blank space.

Loop enable/disable and Return to start are always visible in the transport. An
unset loop retains the actionable ruler-range hint. Seeking uses the runtime
transport acknowledgement and is disabled during recording or plug-in state capture.
Recording options dismiss with Escape/outside focus, and tempo commits on blur or
Enter, with validation and rollback on command refusal. Template save, export and
the command palette share keyboard focus containment/restoration; dialogs consume
application shortcuts. The palette supports arrow navigation and Enter execution.
No schema, DSP, RT or permission changes are introduced.
