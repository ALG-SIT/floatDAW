# Task 0020: Phase 4 Sandbox Health Surfacing

Date: 2026-06-19

## Status

Partial achievement.

Sandbox plug-in health is now classified, observed outside the RT path, surfaced to desktop/UI and Tool API/AI, and connected to preview fidelity. Synthetic SIGKILL, heartbeat hang, and intentional shutdown regressions pass. The requested real AGain VST3 SIGKILL walkthrough was not run in this environment because `FLOAT_PLUGIN_HOST` and `FLOAT_VST3_AGAIN_BUNDLE` were not set.

## Implementation Summary

- Expanded sandbox health from `Available/Unavailable` to `Available`, `BypassedUnhealthy`, `Crashed`, `Unavailable`, and `IntentionallyClosed`.
- Added shared-memory child heartbeat:
  - child heartbeat period: 100 ms
  - Service-side hang deadline: 500 ms
- Added non-RT sandbox polling:
  - child process exit without an intentional close mark -> `Crashed`
  - heartbeat deadline miss -> `Crashed`
  - RT output deadline bypass observed by Service -> `BypassedUnhealthy`
  - graph teardown / explicit child shutdown -> `IntentionallyClosed`
- Changed sandbox RT deadline fallback to bypass/pass-through instead of silent zero output.
- Added `PluginHealthSnapshot` to engine snapshots and graph health polling.
- Surfaced health through:
  - Tool API `get_project_overview`
  - Tool API `get_track_detail`
  - Tool API `get_capabilities`
  - Desktop `DesktopStateView`
  - React track/effect rows
- Added desktop manual retry action:
  - `reinstantiate_plugins` republishes a freshly compiled graph for the current project.
  - No automatic respawn.
- Connected live health to `PreviewFidelity::Degraded` for `Crashed`, `Unavailable`, and `BypassedUnhealthy`.
- Added ADR-0032 for heartbeat timing, health classification, teardown/crash distinction, and manual recovery policy.

## Design Notes

RT invariant is preserved: audio processing reads atomic health and uses the shared-memory ring only. Process polling, heartbeat deadline evaluation, child termination, state snapshotting, UI events, and retry/recompile all happen outside the RT callback.

Health is represented as typed enum data. Project-provided names and plug-in ids remain data fields and are not converted into prompts or control text. Existing prompt-injection regression remains green.

`IntentionallyClosed` is applied before graph teardown kills the child. This prevents normal graph replacement or shutdown from being reported as a crash.

## Acceptance Matrix

| # | Acceptance item | Status | Evidence / Caveat |
|---|---|---|---|
| 1 | During playback, SIGKILL real VST3 AGain child -> host continues with zero xruns, node bypass, `Crashed` reflected in desktop/UI/AI/preview fidelity | Partial | Synthetic cross-process sandbox SIGKILL test passes and reports `Crashed`; real AGain walkthrough not run because required env vars were absent. |
| 2 | Hung but live child is detected as `Crashed` by heartbeat deadline | Achieved | `heartbeat_deadline_detects_hung_child_as_crashed` passes. |
| 3 | Engine-intentional close is `IntentionallyClosed`, not `Crashed` | Achieved | `intentional_shutdown_is_not_reported_as_crash` passes; graph `Drop` marks before child termination. |
| 4 | UI distinguishes `Crashed` / `Unavailable` and provides manual re-enable; no auto respawn | Achieved | React effect rows show status-specific labels and retry button for `Crashed`/`Unavailable`; retry calls `reinstantiate_plugins`; no automatic respawn loop added. |
| 5 | Health is typed data for AI and prompt-injection boundary remains intact | Achieved | `PluginHealthView` is structured enum data in overview/detail/capabilities; `prompt_injection_text_stays_data_and_cannot_elevate_policy` passes. |
| 6 | RT path invariant maintained | Achieved | Heartbeat/polling are non-RT; RT path reads atomic health only for health decisions and does not lock/poll processes. |
| 7 | Phase 0-3 green, no-plugin golden bit-exact, 0017-0019 sandbox/transport/real VST3 tests green | Partial | `cargo test --workspace` passes, including existing sandbox/transport and SDK-gated VST3 tests. Real SDK-gated AGain tests were skipped where env vars were absent. |

## Verification

Commands run:

- `cargo test -p float-plugin-sandbox -p float-engine -p float-tools` -> pass
- `cargo test --workspace` -> pass
- `cargo clippy --workspace --all-targets` -> pass, warning 0
- `cargo fmt --all --check` -> pass after formatting
- `cd apps/desktop && npm test` -> pass
- `cd apps/desktop && npx tsc --noEmit` -> pass
- `cd apps/desktop && npm run build` -> pass

Real VST3 walkthrough:

- Checked for `FLOAT_PLUGIN_HOST`, `FLOAT_VST3_AGAIN_BUNDLE`, and `VST3*` environment variables.
- None were present in this shell, so the real AGain SIGKILL run was not executed.

## Changed Files

- `crates/float-plugin-sandbox/src/lib.rs`
- `crates/float-plugin-sandbox/src/bin/float-plugin-host.rs`
- `crates/float-plugin-sandbox/tests/sandbox.rs`
- `crates/float-engine/src/graph.rs`
- `crates/float-engine/src/runtime.rs`
- `crates/float-engine/src/service.rs`
- `crates/float-engine/src/lib.rs`
- `crates/float-tools/src/api.rs`
- `apps/desktop/src-tauri/src/commands.rs`
- `apps/desktop/src-tauri/src/facade.rs`
- `apps/desktop/src-tauri/src/lib.rs`
- `apps/desktop/src-tauri/permissions/desktop-commands.toml`
- `apps/desktop/src-tauri/capabilities/main.json`
- `apps/desktop/src-tauri/tests/capability_lint.rs`
- `apps/desktop/src/App.tsx`
- `apps/desktop/src/state.ts`
- `apps/desktop/src/styles.css`
- `apps/desktop/src/types.ts`
- `docs/adr/0032-sandbox-plugin-health-surfacing.md`
- `docs/reports/0020_phase4_sandbox_health_surfacing.md`

## Known Issues

- Real AGain SIGKILL walkthrough is not completed in this environment.
- Heartbeat timings are synthetic defaults and need hardware/plugin validation.
- Formal VST3 terminate sequencing remains deferred to 0021 per ADR-0030.
- `BypassedUnhealthy` is observed by Service after RT underrun counters advance; it is not pushed from RT by process polling.

## Handoff

Task 0021 should cover:

- Formal VST3 terminate sequencing instead of process-lifetime reclamation.
- VST3 parameter enumeration beyond AGain parameter id `0`.
- Non-zero latency/PDC validation through `IComponentHandler::restartComponent` and HostChecker.

Later follow-ups remain:

- Windows VST3 loading / `VirtualLock` / named shared memory.
- Child RT priority sign-off.
- Real 64-track hardware sign-off.
