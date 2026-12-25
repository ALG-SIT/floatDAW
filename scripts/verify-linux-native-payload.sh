#!/usr/bin/env bash
# Verify the product files, then (unless --layout) run the installed acceptance.
set -euo pipefail
usage="usage: $0 --layout <usr-prefix> | <usr-prefix> <adelay.vst3 fixture>"
layout_only=0
if [[ ${1:-} == --layout ]]; then
  layout_only=1
  shift
fi
prefix=$(realpath "${1:?$usage}")
scripts=$(cd "$(dirname "$0")" && pwd)
bin=$prefix/bin
resources="$prefix/lib/Float DAW"
binaries=(float-desktop float-headless floatctl float-plugin-host float-vst3-scanner float-mp3-encoder)
for name in "${binaries[@]}"; do
  if [[ ! -f $bin/$name || ! -x $bin/$name || -L $bin/$name ]]; then
    echo "missing or non-executable packaged binary: $bin/$name" >&2
    exit 1
  fi
done
for name in LICENSE NOTICE third-party-notices/lucide.txt third-party/lame/COPYING.LGPLv2.1 \
  third-party/alac/LICENSE-MIT third-party/alac/LICENSE-APACHE factory/instruments/piano_mid.flac \
  factory/demos/kaleido/{demo.json,stems/Piano.m4a}; do
  if [[ ! -f $resources/$name || ! -s $resources/$name || -L $resources/$name ]]; then
    echo "missing or empty packaged resource: $resources/$name" >&2
    exit 1
  fi
done
printf 'native payload layout verified: %s\n' "$prefix"
((layout_only == 0)) || exit 0
fixture=$(realpath "${2:?$usage}")

work=$(mktemp -d "${TMPDIR:-/tmp}/float-native.XXXXXX")
trap 'rm -rf "$work"' EXIT
mkdir "$work/home" "$work/cwd" "$work/runtime"
export HOME=$work/home XDG_CONFIG_HOME=$work/config XDG_DATA_HOME=$work/data XDG_CACHE_HOME=$work/cache
export TMPDIR=$work FLOAT_WORK_DIR=$work/runtime
unset DISPLAY WAYLAND_DISPLAY FLOAT_FACTORY_DIR FLOAT_DESKTOP_BIN FLOAT_PLUGIN_HOST \
  FLOAT_PLUGIN_HOST_PATH FLOAT_VST3_SCANNER FLOAT_MP3_ENCODER_PATH FLOAT_DISABLED_PLUGIN_BACKENDS
cd "$work/cwd"
for name in "${binaries[@]}"; do
  dependencies=$(ldd "$bin/$name")
  printf '%s:\n%s\n' "$name" "$dependencies"
  if [[ $dependencies == *'not found'* ]]; then
    exit 1
  fi
done
"$bin/floatctl" guide >/dev/null
python3 "$scripts/verify_installed_headless.py" --install-root "$bin" \
  --expect-runtime float-headless --output "$work/installed"
cat "$work/installed/report.json"
printf '\n'
bash "$scripts/verify-linux-vst3.sh" "$bin" "$fixture"
