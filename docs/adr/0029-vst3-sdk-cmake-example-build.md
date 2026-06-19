# ADR-0029: VST3 SDK CMake Example Build

## Status

Accepted

## Context

Task 0019 needs reproducible SDK-backed VST3 validation from Steinberg SDK source. The main engine process must not link or load VST3 code.

## Decision

Use the official Steinberg `vst3sdk` checkout plus submodules, built outside the Rust workspace under `target/vst3sdk-xcode` on macOS:

```sh
git clone --depth 1 https://github.com/steinbergmedia/vst3sdk.git external/vst3sdk
git -C external/vst3sdk submodule update --init --recursive --depth 1
cmake -S external/vst3sdk -B target/vst3sdk-xcode -G Xcode \
  -DSMTG_ENABLE_VSTGUI_SUPPORT=ON \
  -DSMTG_ENABLE_VST3_HOSTING_EXAMPLES=OFF \
  -DSMTG_ENABLE_VST3_PLUGIN_EXAMPLES=ON
cmake --build target/vst3sdk-xcode --target again again-simple adelay host-checker --config Release -j 4
```

The generated bundles are discovered with explicit environment variables:

- `FLOAT_VST3_AGAIN_BUNDLE`
- `FLOAT_VST3_ADELAY_BUNDLE`
- `FLOAT_VST3_HOSTCHECKER_BUNDLE`

The Rust bridge build discovers headers through `STEINBERG_VST3_SDK_DIR`. If the SDK is absent, `float-vst3` builds as an unavailable stub.

## Consequences

- SDK source and build output are not vendored into the repository.
- macOS AGain requires VSTGUI and Xcode generator in this SDK revision.
- The reproducible build path is documented and separate from normal workspace tests.
