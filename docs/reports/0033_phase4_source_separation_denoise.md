# Status

Partial pass. The Phase 4 offline denoise and source-separation IPC paths are implemented in `float-ml` and `ml-worker`, with focused tests passing. Full workspace build/fmt/clippy pass. Full workspace test is blocked by two pre-existing/out-of-scope `float-engine` playback failures.

# Acceptance Matrix

| ID | Acceptance | Status | Evidence |
| --- | --- | --- | --- |
| 1 | Denoise job IPC round trip returns processed audio | Pass | `denoise_job_round_trips_over_ipc_and_returns_audio` |
| 2 | Source separation job IPC round trip returns multiple stems | Pass | `separation_job_round_trips_over_ipc_and_returns_two_stems_from_wav` |
| 3 | Worker absent/crash does not break host; degrade maintained | Pass | `offline_jobs_degrade_when_worker_is_unavailable`, existing `crash_restarts_then_permanently_degrades_without_panic` |
| 4 | 0026-0027 lifecycle regressions maintained | Pass for `float-ml`/`ml-worker`; workspace test blocked out of scope | Existing supervisor tests still pass under `TMPDIR=/private/tmp cargo test -p float-ml -p float-ml-worker` |
| 5 | RT sanctuary unchanged | Pass | Only `crates/float-ml`, `apps/ml-worker`, and this required report changed; `float-ml` remains `float-engine` independent |
| 6 | Change scope limited | Partial | Code changes are limited to `crates/float-ml` and `apps/ml-worker`; this report is added under `docs/reports` because the task requires it |
| 7 | `cargo build/test/clippy/fmt --workspace` | Partial | `cargo fmt --check`, `cargo build --workspace`, and `cargo clippy --workspace --all-targets -- -D warnings` pass. `cargo test --workspace` fails in out-of-scope `float-engine` tests listed below |

# Added / Changed Files

| File | Change |
| --- | --- |
| `crates/float-ml/src/lib.rs` | Added offline audio IPC types, denoise/separation jobs, outputs, worker request/response variants, and supervisor methods |
| `apps/ml-worker/src/main.rs` | Added PCM/WAV audio loading, deterministic denoise, deterministic two-stem separation, and worker dispatch |
| `apps/ml-worker/tests/supervisor.rs` | Added denoise round trip, denoise determinism, separation round trip/stem count, and unavailable-worker degrade tests |
| `docs/reports/0033_phase4_source_separation_denoise.md` | This report |

# Lightweight Methods

Denoise uses `DenoiseMethod::ClassicalNoiseGate`: a deterministic block RMS noise-floor estimate with low-level frame attenuation. It is intentionally a classical DSP placeholder, not a product-quality denoiser.

Source separation uses `SeparationMethod::MidSideTwoStem`: stereo mid/side splitting into `vocal` and `accompaniment` stems. For mono input it returns the input as `vocal` and silence as `accompaniment`.

Both methods run inside `ml-worker` only, over the existing length-prefixed JSON IPC path. No `unsafe` was added.

# Verification

Passed:

- `cargo fmt --check`
- `TMPDIR=/private/tmp cargo build --workspace`
- `TMPDIR=/private/tmp cargo clippy --workspace --all-targets -- -D warnings`
- `TMPDIR=/private/tmp cargo test -p float-ml -p float-ml-worker`

Focused test result:

- `float-ml`: 3 passed
- `float-ml-worker` integration tests: 13 passed

Workspace test blocker:

- `TMPDIR=/private/tmp cargo test --workspace` failed in `crates/float-engine/tests/playback_phase0.rs`
- Failing tests: `pdc_aligns_tracks_through_sandbox_gain_test_latency_exactly`, `sandbox_gain_test_runs_in_live_compiled_graph_and_offline_matches_rt`
- These files/crates are explicitly outside task 0033's allowed edit scope.

# Known Limits / Not Done

- No Demucs or other heavy model is integrated.
- No ONNX fixture is added for denoise or separation.
- Separation quality is only route-proving quality; mid/side split is not robust real-world source separation.
- Denoise quality is only route-proving quality; the gate can attenuate quiet wanted material.
- Product API exposure is intentionally not added.

# Handoff

Future work should add model-backed `DenoiseMethod` / `SeparationMethod` variants, reuse the existing ORT EP selection/session lifecycle where appropriate, add model cache keys if outputs become cacheable, and expose product API entry points in a separate task.
