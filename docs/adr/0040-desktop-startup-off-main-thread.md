# ADR-0040: desktop startup off main thread

- Status: Accepted
- Date: 2026-07-09
- Owners: Float DAW maintainers

## Context

Tauri v2 runs the `.setup()` closure on the application main thread. Float DAW desktop previously performed the full project startup sequence inside `.setup()`: selecting a project directory, acquiring the session guard, offering autosave recovery, approving backup or recovery load plans, opening the engine service, and starting resident audio, HTTP, and bridge runtime state.

That sequence used Tauri blocking native dialog APIs for project selection, autosave recovery, and load-plan approval. Calling those blocking dialogs from the main thread can deadlock because the native panel requires the same run loop that the blocking call is holding. The visible symptom was an interactive launch without `--project` showing the folder picker and then hanging.

The frontend also invoked runtime-dependent commands immediately on mount. Moving native startup off `.setup()` means the webview can exist before `DesktopRuntime` has been managed, so initial frontend commands need an explicit readiness boundary.

## Decision

Desktop startup work that can show dialogs or construct runtime state must run outside `.setup()` on a named worker thread. `.setup()` is limited to cloning the `AppHandle`, spawning `float-desktop-startup`, and returning so the Tauri event loop can start immediately.

The startup worker owns this sequence:

1. Resolve the project path from `--project` or the folder picker.
2. Acquire `SessionGuard` and inspect clean or unclean session state.
3. Offer autosave recovery when the previous session was unclean.
4. Approve backup or recovery load plans.
5. Open the project service and start audio, HTTP, bridge, autosave, and UI event runtime.
6. Manage `DesktopRuntime`.
7. Show the initially hidden main window.

The main window is configured with `"visible": false` and is only shown after `DesktopRuntime` is managed. The frontend must call the pull-style `wait_until_ready` command before its initial `query_state`, `list_drafts`, `semantic_summary`, `get_parameter_metadata`, `list_http_grants`, or event subscription setup. `wait_until_ready` is idempotent and waits for managed runtime state, avoiding any event-listener race.

Blocking native dialogs remain permitted in Tauri command handlers that run on command worker threads, such as import and relink dialogs. They must not be introduced into `.setup()` or other synchronous main-thread startup paths.

## Consequences

Positive:

- Native startup dialogs are no longer invoked from the Tauri main thread.
- The event loop starts before the project picker is shown, so the native panel can be driven by the main run loop.
- The first visible UI frame happens after resident runtime state is ready.
- The frontend has a bounded, race-safe readiness handshake instead of relying on event timing.
- `--project <path>` remains a no-dialog path through the same startup worker.

Negative:

- Startup failures now occur after `.setup()` has returned, so they must be logged and followed by app exit from the worker.
- Frontend startup depends on one more native command.
- Native GUI deadlock prevention cannot be fully covered by automated tests in headless CI; source-contract tests and manual macOS verification are still required.

## Alternatives Considered

- **Use Tauri async dialog APIs in `.setup()`**:
  This still leaves the broader runtime construction in `.setup()` and complicates preserving the existing synchronous startup semantics. It also does not address frontend commands racing managed state.

- **Emit a native ready event only**:
  A pure event signal can be missed if the frontend listener is installed after the event is emitted. The chosen command-based readiness gate is pull-style and repeatable.

- **Show the webview immediately with loading UI**:
  This permits runtime-dependent invokes to race unless every call site is independently guarded. Keeping the window hidden until native readiness and adding a mount-level gate keeps the bootstrap boundary centralized.
