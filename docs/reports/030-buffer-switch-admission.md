# 0.3.0: runtime buffer-size admission

## Contract

An audio-device reconfiguration preserves the transport's play state. A new processing quantum is published only after shared sandbox helpers pass their existing ownership barrier. If that barrier is unsafe or exceeds the bounded wait, `EngineService::set_plugin_block_frames` returns `PluginBlockSizeNotAdmissible { frames }`; the old compiler, published generation and audio configuration remain in use. The host reports `UnsupportedConfiguration` and returns the error to the settings caller.

This is the reject-and-retain policy. It preserves receipt validation rather than accepting a helper whose streaming state cannot be transferred safely. Ring sizes, latency limits, shared-memory layout and RT processing rules are unchanged.

## Failure mechanism

Two control-plane mistakes could strand a candidate graph:

1. The device and null backends called `transport.stop()` while reopening audio. A stream stop pauses callbacks; a transport stop also changes `stop_epoch` and the frozen transport identity. `RtProcessor::process_untapped` compares that identity with the last rendered snapshot when adopting shared helpers. A mismatch takes its `RecreateRequired` early return, filling silence before timeline advancement.
2. `set_plugin_block_frames` committed its compiler and published the candidate before the callback checked the helper ownership barrier. A helper can independently refuse this barrier. In the diagnostic run, a retired/skipped READY input hit `still_skipped` in `SandboxGainChain::poll_activation_quiesce_status_with_output`; temporary marker `10` identified that exact branch. The callback then retained the old active generation while repeatedly returning silence for the published candidate. Another buffer change reused the same refused helper rather than restoring the old configuration.

`RecreateRequired` alone distinguishes neither cause. The preserved diagnostic patch assigns a separate marker to the transport-identity predicate, and `diagnostic-sandbox.log` records the helper's skipped-input marker. All temporary instrumentation was removed from production code.

## Capacity hypothesis

The reported 1344-sample latency exceeding `8 * 128` is not an admission constraint:

- `float-plugin-sandbox` allocates fixed maximum-size IPC slots. The deterministic gain tenant has separate plug-in delay storage (`FixedDelay`); the local fallback has separate 4096-sample channel delay arrays.
- `transport_map::maximum_retained_lag(128)` is `131072 - 128`, not eight callbacks. `CompiledGraph::resolve_latency_plan` checks this budget and returns `PdcCapacityExceeded` on actual overflow.
- The pre-fix engine characterization also froze with reported latency zero.
- The Music-profile positive regression admits the 1344-sample Master fixture at 128 frames and verifies continued position movement and nonzero output.

No capacity constant was enlarged.

## Repair

`PlaybackRuntime::prepare_block_size_activation` runs on the service thread. It selects the actual retained graph, freezes callbacks with the existing control-capture guard, waits for old state leases, and closes/drains the shared helper admission barrier. The state/helper wait is bounded at 100 ms after acquiring the guard. Guard acquisition itself uses the existing bounded capture mechanism. A staged CLAP state capture can supply its existing guard, avoiding a nested capture failure.

On refusal or timeout it reopens the source helper gates before releasing the callback freeze. On success the freeze stays alive through the reserved graph publication. `set_plugin_block_frames` performs this step before committing its project/compiler state or generation. The device and null hosts propagate failure before committing the requested buffer configuration; the device host uses its existing old-stream recovery path.

Backend reconfiguration no longer issues a transport stop. Explicit user transport commands retain their existing semantics.

## Regression coverage

- `float-engine/tests/buffer_size_transport.rs::buffer_switch_during_playback_keeps_advancing`: public `EngineService`/`RtProcessor`, actual same-worktree child, application Music profile, Master latency 1344 and zero, sequence 256 → 128 → 512 → 256. Checks transport, active generation, helper health and resumed output.
- `inadmissible_buffer_change_keeps_previous_graph_playing`: an actual child owns a deterministic gated request. The existing gated tenant supports 128-frame blocks, so its refusal case uses 128 → 64. Checks the structured error, unchanged activation state, continued old playback after gate release, and switching back. On base `909d81bb` the unchanged test fails because the call incorrectly returns `Ok(true)` (Cargo exit 101); after repair it passes.
- `runtime::plugin_parameter_cache_tests::block_size_admission_reuses_an_existing_capture_guard`: verifies that admission preserves the caller's capture freeze until publication.
- Desktop `buffer_reconfiguration_preserves_playing_transport_with_master_latency`: paced null `AudioHost` with the deterministic local gain fallback in a dedicated subprocess. The fallback isolates transport-stop behavior from cross-process scheduling. The original host stop behavior fails; this test is not presented as native-child qualification.

## Headless observation

The same-worktree `float-desktop`, `floatctl` and `float-plugin-host` were built and run against a throwaway persisted project, isolated `FLOAT_CONFIG_DIR`, 48 kHz null backend and a Master gain tenant reporting 1344 samples. Launch used `floatctl launch --project P --no-audio --http-port 0`; the project had already been created separately. Playback used `transport_control '{"action":{"action":"play"}}'`. Each settings request used `set_app_settings` with `apply_audio=true` and was followed by state/metrics readback.

| Requested frames | Result | Actual frames | Position after request (samples) | Playing |
| --- | --- | --- | --- | --- |
| 128 | rejected | 256 | 19968 → 28672 | true |
| 512 | rejected | 256 | 39424 → 57856 | true |
| 256 | accepted/no change | 256 | 68864 → 85760 | true |

The helper stayed `available` with raw latency 1344. On base `909d81bb`, the same native headless project froze at 17920 → 17920 with `playing=true` after the 128-frame request (reproduction exit 1). A fresh launch at 128 frames advanced 22016 → 32128; later unsupported switches retained that working 128-frame configuration. These are debug/null-backend integration observations, not hardware-device or release-performance measurements.

## Reproduction and gates

Run from this worktree with `zsh -lic`, `CARGO_TARGET_DIR="$PWD/target"`, `CARGO_BUILD_JOBS=4`, and `FLOAT_PLUGIN_HOST="$PWD/target/debug/float-plugin-host"`. Select a short scratch `TMPDIR` on macOS when the normal scratch path exceeds the Unix-domain socket path limit.

```sh
cargo build -p float-desktop -p float-tools -p float-plugin-sandbox --bins
cargo test -p float-engine --test buffer_size_transport -- --nocapture
cargo test -p float-desktop --lib runtime::tests::buffer_reconfiguration_preserves_playing_transport_with_master_latency -- --exact --nocapture
cargo clippy -p float-desktop -p float-engine --all-targets -- -D warnings
cargo fmt -p float-desktop -p float-engine -- --check
cargo test -p float-desktop -p float-engine --no-fail-fast -- --test-threads=1
cargo +nightly miri test -p float-engine --test basedrop_adoption_gate shared_cell_miri_smoke -- --exact
```

Local evidence is retained under ignored `artifacts/bug-h/`: `transaction-red-engine.log`, `diagnostic-sandbox.log`, `temporary-diagnostics.patch`, the host RED logs, `e2e-base909d81bb-native.json`, `e2e-final-transaction-verified.json`, `e2e-fresh128-verified.json`, and `final-v2/` gate receipts/logs. Discovery tokens and project/runtime data are excluded from commits.

## Gate results

Final regression tests, touched-crate Clippy/fmt, the final binary build and the Miri shared-cell smoke test exited 0. The complete serial touched-crate run exited 101 because `graph_swap_stress::thousand_graph_swaps_under_active_rt_are_all_reclaimed` observed 1000 retired graphs against 1001 swaps. The same unchanged assertion failed on base `909d81bb` in repetition 9; its earlier repetitions passed. This existing retirement race remains outside the buffer-size fix.

An earlier parallel broad run also failed timing-sensitive capture and recording-injection tests; their focused reruns and the serial run passed. The original failures are retained in `final/touched-tests.log` and `focused-timing-rerun.log`. The broad suite is therefore reported with its actual nonzero exit, rather than promoted to an all-green result.

## Limits

A busy or invalid helper may reject a supported buffer size; the user keeps the working size and can retry after the helper becomes admissible. The bounded service-thread wait may briefly silence callbacks while the device is reopening. Hardware device reopening, simultaneous sample-rate changes, release CPU distributions, and third-party vendor plug-ins require their separate qualification lanes.
