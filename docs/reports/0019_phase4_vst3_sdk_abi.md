# 0019 Phase 4 VST3 SDK ABI Report

## Status

Partial. Acceptance #1-#4 and the core #1-#3 objective are achieved. Acceptance #5 is not fully achieved because Steinberg SDK 3.8 ADelay does not report non-zero `getLatencySamples()` in this SDK revision, and HostChecker also reports 0 in the current minimal lifecycle unless its latency parameter/restart path is implemented.

## Implemented

- Added `float-vst3` SDK-backed C++ bridge: bundle load, `GetPluginFactory`, class enumeration, component/controller creation, connection, activation, setup, process, state get/set.
- Added `float-plugin-host --vst3-bundle` child mode behind `float-plugin-sandbox/vst3-child`.
- Added `vst3:dev.steinberg.again` live graph tenant. Main engine does not load VST3; it spawns `float-plugin-host` and uses the 0017 shared-memory transport.
- Added live `CompiledGraph` regression proving real AGain output equals `input * gain` after the fixed 128-sample transport latency.
- Added AGain state blob regression through existing BLAKE3 `blobs/plugin_state`.

## SDK Build

Source:

- `https://github.com/steinbergmedia/vst3sdk.git`
- checkout observed: `58f8da7`
- SDK project version from CMake: `3.8.0`

Commands used:

```sh
git clone --depth 1 https://github.com/steinbergmedia/vst3sdk.git external/vst3sdk
git -C external/vst3sdk submodule update --init --recursive --depth 1
cmake -S external/vst3sdk -B target/vst3sdk-xcode -G Xcode \
  -DSMTG_ENABLE_VSTGUI_SUPPORT=ON \
  -DSMTG_ENABLE_VST3_HOSTING_EXAMPLES=OFF \
  -DSMTG_ENABLE_VST3_PLUGIN_EXAMPLES=ON
cmake --build target/vst3sdk-xcode --target again again-simple adelay host-checker --config Release -j 4
```

Built bundles:

- `target/vst3sdk-xcode/VST3/Release/again.vst3`
- `target/vst3sdk-xcode/VST3/Release/again-simple.vst3`
- `target/vst3sdk-xcode/VST3/Release/adelay.vst3`
- `target/vst3sdk-xcode/VST3/Release/host-checker.vst3`

Runtime env used:

```sh
STEINBERG_VST3_SDK_DIR=$PWD/external/vst3sdk
FLOAT_PLUGIN_HOST=$PWD/target/debug/float-plugin-host
FLOAT_VST3_AGAIN_BUNDLE=$PWD/target/vst3sdk-xcode/VST3/Release/again.vst3
FLOAT_VST3_ADELAY_BUNDLE=$PWD/target/vst3sdk-xcode/VST3/Release/adelay.vst3
FLOAT_VST3_HOSTCHECKER_BUNDLE=$PWD/target/vst3sdk-xcode/VST3/Release/host-checker.vst3
```

## Acceptance Matrix

| # | Acceptance | Status | Evidence |
|---|---|---|---|
| 1 | Official Steinberg SDK 3.8+ CMake build, AGain and possible ADelay from source | Achieved | Xcode CMake build produced `again.vst3`, `again-simple.vst3`, `adelay.vst3`, `host-checker.vst3`. |
| 2 | AGain loaded in `float-plugin-host` via `float-vst3`; host process does not link/load VST3 | Achieved | `float-plugin-host` built with `vst3-child`; engine only spawns child and uses shared memory. |
| 3 | Real AGain processes live `CompiledGraph` over 0017 shared memory and output matches `input * gain` | Achieved | `cargo test -p float-engine sdk_again_runs_in_child_over_shared_memory_live_compiled_graph -- --nocapture` passed. |
| 4 | VST3 state as content-addressed blob round-trips and reproduces output | Achieved | `float-vst3` AGain state test stores/loads BLAKE3 blob and matches output. |
| 5 | `getLatencySamples()` real value flows to PDC; non-zero ADelay phase validation | Partial | Real query path exists and AGain contributes `0 + 128` transport latency to graph PDC. ADelay reports 0; HostChecker reports 0 in current minimal lifecycle without latency restart handling. |
| 6 | Phase 0-3 green, no-plugin golden and 0017/0018 tests preserved | Achieved | `cargo test --workspace` passed; sandbox and `builtin-test:` tests remained green. |

## Commands And Results

- `cmake --build target/vst3sdk-xcode --target again again-simple adelay --config Release -j 4`: passed.
- `cmake --build target/vst3sdk-xcode --target host-checker --config Release -j 4`: passed.
- `STEINBERG_VST3_SDK_DIR=$PWD/external/vst3sdk cargo build -p float-plugin-sandbox --features vst3-child --bin float-plugin-host`: passed.
- `cargo test --workspace`: passed.
- `cargo clippy --workspace --all-targets`: passed with no warnings.
- `STEINBERG_VST3_SDK_DIR=$PWD/external/vst3sdk cargo clippy -p float-plugin-sandbox --features vst3-child --all-targets`: passed.
- `apps/desktop npm test`: passed.
- `apps/desktop npx tsc --noEmit`: passed.
- `apps/desktop npm run build`: passed.

## Known Gaps

- Non-zero VST3 latency PDC remains incomplete. ADelay's SDK implementation has real delay DSP but does not override `getLatencySamples()`. HostChecker has latency machinery, but enabling non-zero latency requires parameter edit/restart/component-handler work outside this concentrated ABI pass.
- `float-vst3` currently treats VST3 object/module reclamation as child process lifetime to avoid teardown crashes from SDK examples under the minimal host.
- Only AGain gain parameter id `0` is bridged for live graph processing.

## Licensing And Trademark

The SDK is fetched from Steinberg's official GitHub repository. This task uses “VST3” only as a nominative plug-in format name. SDK source and build products are not vendored into this repository.

## Changed Files

- `crates/float-vst3/Cargo.toml`
- `crates/float-vst3/build.rs`
- `crates/float-vst3/src/bridge.cpp`
- `crates/float-vst3/src/lib.rs`
- `crates/float-plugin-sandbox/Cargo.toml`
- `crates/float-plugin-sandbox/src/lib.rs`
- `crates/float-plugin-sandbox/src/bin/float-plugin-host.rs`
- `crates/float-engine/src/graph.rs`
- `crates/float-engine/tests/playback_phase0.rs`
- `docs/adr/0029-vst3-sdk-cmake-example-build.md`
- `docs/adr/0030-vst3-abi-child-process-bridge.md`
- `docs/adr/0031-vst3-ibstream-state-blobs.md`
- `docs/reports/0019_phase4_vst3_sdk_abi.md`
