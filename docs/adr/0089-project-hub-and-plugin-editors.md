# ADR-0089: Projectless home and isolated plugin editors

- Status: Accepted for implementation; gates tracked in task 0089
- Date: 2026-09-13

## Context

The initial native New/Open prompt runs before the editor becomes visible. The
existing React ProjectStart is an empty-project helper, not a project selector.
Settings and plugin discovery should be accessible before an engine is created.
AUv2 and VST3 must support instruments, effects, multiple outputs, sidechains,
state restoration and native editor windows, including equivalent built-in windows.

## Decision

The application owns settings, recent projects and the plugin catalog independently
of a project runtime. A projectless shell displays Home immediately and mounts the
editor only after a pullable startup state reports readiness. Explicit project CLI
and non-interactive/headless startup retain their existing policies. Project
selection, cancellation and failed loading leave a usable home screen. Session
locking, recovery and shutdown must remain service-owned. This supersedes the
hidden-until-project-ready UI requirement in ADR-0040, not its main-thread rules.

Factory templates and samples are immutable sources, instantiated into a fresh
destination. User templates contain a consistent saved project and its required
media and plugin states, not live session locks, automation credentials or history
from a different session. Creation never replaces an existing project. Project
edits and sample generation use CommandBus. App preferences are not project edits.

Foreign plugins remain isolated per instance (ADR-0015). On macOS the plugin child
owns NSApplication/NSWindow and the plugin's native view, with its main thread
servicing the native event loop. The audio worker does not run that loop. Parent
process NSView addresses are never sent to the child. Only bounded control
messages (open, focus, close, size and status) cross the process boundary. Built-in
and generic editors use restricted application windows. Closing an editor leaves
the processor alive. Removing the instance or closing the project closes its view
before processor teardown.

Native GUI parameter gestures are validated, echoed through existing parameter
Commands and consolidated into one history operation per gesture. Non-parameter
state is captured on the non-RT side and committed through the existing state-blob
and preset mechanism. A rejected edit restores committed state. No second plugin
instance is created merely to display an editor. A control-side Arc handle retains
an unchanged sandbox processor across unrelated graph recompilations; preview
compiles cannot write to it. The native supervisor tracks per-parameter gesture
IDs and the committed revision at BeginEdit. PerformEdit previews only, EndEdit
commits once, and dropped/malformed/stale gestures restore committed values.
Application-side Undo and parameter edits synchronize the same native controller.
Detached presets use a single instance-scoped `set_plugin_editor_parameters`
transaction, so validation failure never leaves a partly applied preset.

Plugin descriptors expose roles and bus capabilities. Bus routing is explicit,
validated before commit and saved with the project. Cycles and unsupported layouts
are rejected atomically. Extra output and sidechain paths participate in latency
compensation. Graph allocation/destruction and bus negotiation stay off RT.

## Built-in device editors (addendum, 2026-09-15)

Detached editors for Float's built-in processors draw each device as an instrument
panel instead of a generic knob grid: the EQ shows its exact crossover response with
pre/post analyzer traces and draggable bands; the compressor, limiter and gate draw
their transfer or level history with draggable threshold/ceiling, live input and
gain-reduction meters (including an analogue-style GR needle); the saturator,
chorus, delay, reverb and synth draw their transfer curve, modulation, echo pattern,
decay or ADSR/filter response. Curves are computed from the same formulas as the
DSP. A layout is used only when the instance reports every parameter it binds;
otherwise the generic grid remains.

Gestures keep the CommandBus boundary. Pointer or key movement calls
`preview_plugin_editor_parameter`, which writes live-graph atomics only (no revision,
history or project change). Release commits once through
`set_plugin_editor_parameter(s)` with the revision fence; multi-parameter points
(e.g. decay+sustain) are one atomic transaction and one Undo step. Escape, pointer
cancel and rejected commits preview the committed value again. The engine refuses
previews for non-built-in processors, out-of-catalog values, latency-changing
parameters (limiter lookahead) and automated parameters. A previewed processor is
never adopted by the next compile, so an abandoned preview cannot survive a rebuild.

`get_plugin_editor_meters` reads an instance tap captured around built-in
`process_frame` with fixed atomic storage: input/output peak holds, a processed-frame
counter (used to show an idle state), and for the EQ only, pre/post 2048-sample rings
analysed on the Service thread and sent truncated to 20 kHz at 0.1 dB. Gain
reduction drained from a processor is folded into separate mixer and editor holds,
so the mixer meters and an open editor no longer steal each other's peaks. Both
commands are instance-scoped by the editor window label and granted to
`plugin-editor-*` windows in addition to the main window.

## UX and verification

Use existing design tokens and localization. Follow apple-design, emil-design-eng
and design:ux-copy: immediate feedback, visible keyboard focus, focus restoration,
specific action labels, actionable errors and reduced-motion support. Frequent DAW
actions do not gain decorative animation; startup never waits for plugin scanning.

Headless contracts prove edits, persistence, routing and failures; floatui proves
React/backend consistency; native computer use/E2E proves actual startup and
foreign editor focus, resize and lifecycle. Real-device audio capture and release
CPU/callback metrics are recorded separately from NullBackend and fixture results.

AUv3, VST2, ARA and non-macOS live testing are outside this delivery. Installed
bundles alone do not establish compatibility. Unavailable licenses/hardware remain
explicit unverified entries rather than successful tests.

## macOS application launch completion (addendum, 2026-10-04)

The child manually pumps AppKit rather than calling `NSApplication.run`, which
[normally calls `finishLaunching`](https://developer.apple.com/documentation/appkit/nsapplication/finishlaunching%28%29).
Creating an NSApplication and selecting Accessory policy alone did not make the
ADSR editor visible, even when the native open/show protocol reported success.
In a controlled copy, changing only the helper to finish launching at presentation
made the actual native window visible; the GUI executable retained its Mach-O UUID.

Complete launch once on the main thread immediately before an explicit native
window presentation (immediate-show or hidden-view show). Set the process-local
guard before calling AppKit because launch notifications can synchronously re-enter
presentation. Audio-only bootstrap and hidden parent creation retain their existing
policy and do not finish launching. This adds no editor instance, permission grant,
state mutation or RT operation. A main-thread native subprocess fixture covers both
presentation paths, reentrancy, off-main show rejection, repeated show/hide, and the
absence of launch notifications or windows during bootstrap. Real window evidence
does not establish sample assignment or vendor DSP compatibility.

## Native editor stacking (addendum)

Generic editor windows are Tauri children of the main window. Native (CLAP/VST3/AU)
editors are created in the sandbox process, which cannot be an AppKit child window
or a safe Win32 owner of the host window (a cross-process owner attaches input
queues, so a hung plug-in could freeze the host UI). Native editors therefore
use the usual DAW rule: they float while Float DAW is the active application.

- The host sets `FLOAT_HOST_PID` in `sandbox_command`; the child validates it
  (positive integer) and treats a missing/invalid value as "do not float".
- The decision is the pure function `editor_stacking::should_float(host, own,
  foreground, foreground_parent)`: float when the foreground process is the host,
  the sandbox itself, or a sibling sandbox whose parent is the host (so activating
  one plug-in never sends another plug-in's editor behind the DAW).
- macOS (`native_editor.mm`): an `NSWorkspaceDidActivateApplicationNotification`
  observer plus a throttled poll in the event pump set editor windows to
  `NSFloatingWindowLevel` or `NSNormalWindowLevel`, only for `FloatNativeEditorWindow`s.
  Windows use `hidesOnDeactivate = NO` and `FullScreenAuxiliary`. Re-leveling never
  activates the application, so focus is not stolen.
- Windows (`native_editor.rs`): a `SetWinEventHook(EVENT_SYSTEM_FOREGROUND)` out-of-context
  hook on the GUI thread toggles `HWND_TOPMOST`/`HWND_NOTOPMOST` with
  `SWP_NOACTIVATE|NOMOVE|NOSIZE`; when dropping topmost the window is placed
  directly behind the new foreground window (unless that is itself topmost).
- Linux has no native editors; nothing changes.

Status: unit-tested policy on Linux CI, Windows target type-checked; real-device
verification on macOS and Windows is pending.
