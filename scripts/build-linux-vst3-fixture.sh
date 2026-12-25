#!/usr/bin/env bash
# Build the same SDK sample once for all Linux package acceptance runs.
set -euo pipefail
build=${1:?expected fixture build directory}
cmake -S "${STEINBERG_VST3_SDK_DIR:?}" -B "$build" -DCMAKE_BUILD_TYPE=Release \
  -DSMTG_ENABLE_VSTGUI_SUPPORT=OFF -DSMTG_ENABLE_VST3_HOSTING_EXAMPLES=OFF \
  -DSMTG_ENABLE_VST3_PLUGIN_EXAMPLES=ON -DSMTG_CREATE_PLUGIN_LINK=OFF \
  -DSMTG_RUN_VST_VALIDATOR=OFF
cmake --build "$build" --target adelay -j 4
