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
