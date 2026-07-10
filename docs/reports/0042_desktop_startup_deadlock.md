# 0042 desktop startup deadlock report

Date: 2026-07-09

## Changed files

- `apps/desktop/src-tauri/src/lib.rs`
- `apps/desktop/src-tauri/src/commands.rs`
- `apps/desktop/src-tauri/tauri.conf.json`
- `apps/desktop/src/App.tsx`
- `apps/desktop/src-tauri/tests/startup_contract.rs`
- `docs/adr/0040-desktop-startup-off-main-thread.md`
- `docs/reports/0042_desktop_startup_deadlock.md`

Note: `docs/tasks/0042_desktop_startup_dialog_deadlock.md` was present as an untracked input task file before implementation and was not modified.

## Before call graph

```text
Tauri main thread
run()
  -> Builder::setup(|app|)
     -> select_project_dir(app.handle())
        -> --project path: return PathBuf without dialog
        -> interactive path: dialog.file().blocking_pick_folder()
     -> SessionGuard::acquire()
     -> propose_autosave_recovery()
        -> dialog.message(...).blocking_show()
        -> accepted: save autosave as current
     -> approve_load_plan()
        -> LoadBackup: dialog.message(...).blocking_show()
        -> EnterRecovery: dialog.message(...).blocking_show()
     -> open_project_service_from_plan()
     -> AudioHost::start()
     -> ResidentHttpServer::start()
     -> BridgeServer::start()
     -> app.manage(DesktopRuntime)
     -> spawn_autosave_timer()
     -> spawn_event_pump()
```

Problem: the interactive folder picker, autosave recovery dialog, and load-plan dialogs could all execute inside `.setup()` on the Tauri main thread.

## After call graph

```text
Tauri main thread
run()
  -> Builder::setup(|app|)
     -> clone AppHandle
     -> spawn std::thread "float-desktop-startup"
     -> return Ok(())
  -> Tauri event loop starts

Startup worker thread "float-desktop-startup"
initialize_desktop_runtime(app_handle)
  -> debug_assert current thread name == "float-desktop-startup"
  -> select_project_dir(&app)
     -> --project path: return PathBuf without dialog
     -> interactive path: dialog.file().blocking_pick_folder()
  -> SessionGuard::acquire()
  -> propose_autosave_recovery()
     -> dialog.message(...).blocking_show()
     -> Yes: save autosave as current
     -> No: return Err, close SessionGuard, app.exit(0)
  -> approve_load_plan()
     -> LoadBackup Yes: continue
     -> LoadBackup No: return Err, close SessionGuard, app.exit(0)
     -> EnterRecovery: show error, return Err, close SessionGuard, app.exit(0)
  -> open_project_service_from_plan()
  -> AudioHost::start()
  -> ResidentHttpServer::start()
  -> BridgeServer::start()
  -> app.manage(DesktopRuntime)
  -> spawn_autosave_timer()
  -> spawn_event_pump()
  -> get_webview_window("main").show()

Frontend mount
  -> invoke("wait_until_ready")
     -> loops until AppHandle::try_state::<DesktopRuntime>() succeeds, bounded at 30s
  -> refresh()
  -> refreshHttpGrants()
  -> listen("float://event")
  -> invoke("subscribe_events")
```

`commands.rs` still contains blocking dialogs for command handlers (`import_media`, `relink_missing_media`, destructive confirmations). Those are not the startup `.setup()` path and were explicitly out of scope for this task.

## Acceptance matrix

| # | Condition | Result |
|---|---|---|
| 1 | `.setup()` and synchronous main-thread startup path no longer call `blocking_*` dialogs | PASS. `.setup()` now only spawns `float-desktop-startup` and returns. Source-contract test `setup_does_not_call_blocking_dialogs` passed. Grep still finds startup blocking dialogs in `lib.rs`, but they are only reachable from `initialize_desktop_runtime` on the worker thread. |
| 2 | Startup processing runs off the main thread | PASS. `.setup()` spawns named thread `float-desktop-startup`; `initialize_desktop_runtime` has a debug assert for that thread name. |
| 3 | Window is shown after runtime management | PASS. `tauri.conf.json` sets `"visible": false`; `initialize_desktop_runtime` calls `app.manage(runtime)` before `window.show()`. |
| 4 | Frontend initial invokes are race-safe after readiness | PASS. `wait_until_ready` polls managed runtime state; `App.tsx` awaits it before `refresh`, grants refresh, event listening, and `subscribe_events`. |
| 5 | cancel/decline exits cleanly and SessionGuard marker is consistent | PASS by implementation inspection. Picker cancel exits before guard acquisition. Autosave decline, backup decline, and recovery-required error return through the startup error path; if a guard was acquired it is explicitly `close()`d before `app.exit(0)`. Manual GUI confirmation remains maluyuu手動. |
| 6 | `--project` path remains no-dialog immediate open | PASS by implementation inspection. `select_project_dir` still returns the next `--project` arg before any dialog call and is now called on the startup worker. Manual smoke remains maluyuu手動. |
| 7 | Rust build/clippy/fmt pass | PASS. See command summary. |
| 8 | Desktop npm test/tsc/build pass | PASS. See command summary. |
| 9 | Regression guard added where practical | PASS. Added `apps/desktop/src-tauri/tests/startup_contract.rs`; native dialog automation remains not covered and requires manual macOS verification. |
| 10 | ADR-0040 added | PASS. Added `docs/adr/0040-desktop-startup-off-main-thread.md`. |

## Verification command summary

```text
cargo fmt --all --check
PASS, no output.
```

```text
cargo build -p float-desktop
PASS. Finished dev profile for float-desktop.
```

```text
cargo clippy --workspace --all-targets -- -D warnings
PASS. Finished dev profile with float-desktop and workspace targets checked.
```

```text
cargo test -p float-desktop --test startup_contract
PASS. 2 passed; 0 failed.
```

```text
cd apps/desktop && npm test
PASS. Test Files 2 passed; Tests 11 passed.
```

```text
cd apps/desktop && npx tsc -b
PASS, no output.
```

```text
cd apps/desktop && npm run build
PASS. tsc -b and vite build completed; 23 modules transformed.
```

Grep check:

```text
rg -n "blocking_|\.setup\(|float-desktop-startup|wait_until_ready|visible" \
  apps/desktop/src-tauri/src apps/desktop/src-tauri/tauri.conf.json apps/desktop/src/App.tsx
```

Summary: `.setup()` is present at `lib.rs:122` and only spawns `float-desktop-startup`; `visible: false` is present in `tauri.conf.json`; `wait_until_ready` is present in native commands and awaited in `App.tsx`. Remaining `blocking_*` hits are startup helper functions now called by the worker thread, plus pre-existing command handlers.

## Remaining work

- maluyuu manual GUI verification: launch without `--project`, confirm the folder picker can navigate/select/cancel without beachball.
- maluyuu manual GUI verification: launch with `--project <path>` and confirm the project opens without showing the folder picker.
- Native dialog behavior itself is not automated; the added regression guard covers source-level startup structure only.
