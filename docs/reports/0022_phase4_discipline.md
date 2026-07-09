# Codex Task 0022 Report: Phase 4 Discipline Closeout

Date: 2026-07-07

## Summary

Task 0022 completed the 0021 closeout follow-ups: ADR wording was corrected by
amendment, MCP 2026-07-28 migration is deliberately held by ADR, SDK-gated VST3
coverage now fails when explicitly required, self CLAP binary-dependent tests no
longer make `cargo test --workspace` depend on prior build order, and
`test_out.txt` was removed/ignored.

No RT audio callback behavior was moved to allocation, locking, file I/O, or
syscall paths. The touched non-test runtime additions are non-RT service/test
surface for targeted sandbox child termination and existing atomic PDC state.

## Implementation Notes

### ADR-0035 Amendment

Added `Amended (2026-07-07)` to
`docs/adr/0035-non-zero-dynamic-latency-pdc-resolution.md`.

The amendment records that `resolve_pdc()` updates `chain_latency` and
`compensated_delay` with atomic stores only; RT render Acquire-loads
`compensated_delay` and adjusts the source index; no delayline resize happens on
the RT path; fallback delay arrays are `[AtomicU32; 4096]` for L/R; sandbox
latency is clamped by `MAX_SANDBOX_LATENCY_SAMPLES = 4096` and the fixed
128-sample transport latency is added. It references the 0021 report §6.4 and
`pdc_resolve_during_callback_path_is_allocation_free`.

The 4096 clamp remains a known limitation. Surfacing overflow is task 0023.
Dynamic cap increases are left to a future non-RT graph recompilation path.

### ADR-0037

Added `docs/adr/0037-mcp-2026-07-28-spec-hold.md`.

Decision: Float stays on MCP 2025-11-25 until rmcp has stable 2026-07-28 support
and Float completes a separate ADR for session-independent Tool API
authentication. Impact scope and monitoring items are documented.

### SDK-Gated Skip Closure

Added `FLOAT_REQUIRE_VST3_SDK` behavior:

- `float-vst3` exposes `sdk_bundle_or_skip()`.
- `float-vst3` and `float-plugin-sandbox` SDK bundle discovery uses that helper.
- `float-engine` AGain/host discovery now panics with an explicit message when
  `FLOAT_REQUIRE_VST3_SDK` is set.
- Unset behavior remains explicit skip + pass.

### Self CLAP Build-Order Discipline

Chose explicit skip/fail rather than self-building cdylibs inside tests. This
keeps test time and side effects bounded.

- `FLOAT_REQUIRE_SELF_CLAP=1` turns missing self CLAP cdylib into a hard fail.
- Missing cdylib without the require flag produces an explicit skip in
  `float-self-clap` and engine CLAP-host integration tests.
- Engine sandbox-child tests are serialized by a process-local test mutex so
  default parallel `cargo test` no longer lets child-process timing tests
  interfere with one another.
- `sdk_again_sigkill_recovers_to_bypass_and_reports_crashed` now kills only its
  own sandbox child instead of `pkill -f float-plugin-host`.

### Repository Hygiene

Removed untracked `test_out.txt` and added `test_out.txt` to `.gitignore`.

## Verification

| Command | Result | Notes |
| --- | --- | --- |
| `cargo test -p float-vst3 -- --nocapture` | PASS | SDK bundles detected and AGain/ADelay/host-checker coverage ran. |
| `FLOAT_REQUIRE_VST3_SDK=1 cargo test -p float-vst3 -- --nocapture` | PASS | Required SDK case with available bundles. |
| `FLOAT_REQUIRE_VST3_SDK=1 FLOAT_VST3_AGAIN_BUNDLE=/tmp/float-missing-again.vst3 cargo test -p float-vst3 tests::sdk_backed_again_state_roundtrip_reproduces_output_when_bundle_is_configured -- --exact --nocapture` | EXPECTED FAIL | Failed with explicit message that AGain bundle is required and missing. |
| `FLOAT_VST3_AGAIN_BUNDLE=/tmp/float-missing-again.vst3 cargo test -p float-vst3 tests::sdk_backed_again_state_roundtrip_reproduces_output_when_bundle_is_configured -- --exact --nocapture` | PASS | Explicit skip message, no require flag. |
| `cargo test -p float-plugin-sandbox --test sandbox --features vst3-child -- --nocapture` | PASS | 9 passed. |
| `FLOAT_REQUIRE_VST3_SDK=1 cargo test -p float-plugin-sandbox --test sandbox --features vst3-child -- --nocapture` | PASS | 9 passed with real SDK bundles. |
| `find target/debug target/debug/deps -maxdepth 1 \( -name 'libfloat_self_clap.dylib' -o -name 'float_self_clap.dll' -o -name 'libfloat_self_clap.so' \) -print -delete` | PASS | Deleted existing self CLAP cdylib outputs before clean-order verification. |
| `cargo test -p float-engine --test playback_phase0 -- --nocapture` | PASS | With cdylib absent, engine CLAP-host tests explicitly skipped. |
| `cargo test --workspace` | PASS | Deterministic workspace result after clean cdylib deletion and fixes. |
| `cargo clippy --workspace --all-targets -- -D warnings` | PASS | No warnings. |
| `cargo fmt --all --check` | PASS | Formatting clean. |
| `npm test` in `apps/desktop` | PASS | 1 test passed. |
| `npx tsc -b` in `apps/desktop` | PASS | TypeScript build check. |
| `npm run build` in `apps/desktop` | PASS | Runs `tsc -b && vite build`. |

Note: `npm run tsc` was attempted and failed because `apps/desktop/package.json`
has no `tsc` script. The equivalent `npx tsc -b` and `npm run build` both pass.

## Acceptance Matrix

| # | Condition | Status | Evidence |
| --- | --- | --- | --- |
| 1 | ADR-0035 amended with resize correction, atomic/store/load facts, preallocation, clamp, and 0023/future-task notes. | Achieved | `docs/adr/0035-non-zero-dynamic-latency-pdc-resolution.md`. |
| 2 | ADR-0037 created with 2026-07-28 facts, hold decision, migration conditions, impact scope, monitoring. | Achieved | `docs/adr/0037-mcp-2026-07-28-spec-hold.md`. |
| 3 | `FLOAT_REQUIRE_VST3_SDK=1` three-case verification recorded. | Achieved | PASS with bundles, expected FAIL with missing AGain override, PASS skip without require. |
| 4 | Clean `cargo test --workspace` is deterministic with no self CLAP build-order dependency. | Achieved | cdylib outputs deleted, engine missing-cdylib skip verified, final `cargo test --workspace` PASS. |
| 5 | Existing test suite green: workspace, clippy, fmt, desktop npm test/tsc/build, SDK sandbox. | Achieved | Verification table above. |
| 6 | RT invariants maintained and allocation gates green. | Achieved | `pdc_resolve_during_callback_path_is_allocation_free`, callback allocation gates, and clippy/test suite PASS. |

## Changed Files

- `.gitignore`
- `crates/float-vst3/src/lib.rs`
- `crates/float-plugin-sandbox/tests/sandbox.rs`
- `crates/float-plugin-sandbox/src/lib.rs`
- `crates/float-engine/src/graph.rs`
- `crates/float-engine/src/runtime.rs`
- `crates/float-engine/src/service.rs`
- `crates/float-engine/tests/playback_phase0.rs`
- `crates/float-self-clap/tests/host_roundtrip.rs`
- `docs/adr/0035-non-zero-dynamic-latency-pdc-resolution.md`
- `docs/adr/0037-mcp-2026-07-28-spec-hold.md`
- `docs/reports/0022_phase4_discipline.md`

## Remaining Work

- Task 0023: surface sandbox latency clamp overflow.
- Future task: raise sandbox latency cap through non-RT graph recompilation if
  required.
- Future ADR: session-independent Tool API authentication before any MCP
  2026-07-28 migration.
