#!/usr/bin/env bash
# Usage: verify-linux-headless.sh [--portable] BIN_DIR OUTPUT_DIR [BASE_IMAGE ...]
set -euo pipefail
portable=0
if [[ ${1:-} == --portable ]]; then
  portable=1
  shift
fi
if (($# < 2)); then
  echo "usage: $0 [--portable] BIN_DIR OUTPUT_DIR [BASE_IMAGE ...]" >&2
  exit 2
fi
bins=$(cd "$1" && pwd -P)
mkdir -p "$2"
out=$(cd "$2" && pwd -P)
scripts=$(cd "$(dirname "$0")" && pwd -P)
shift 2
if (($# == 0)); then set -- debian:13-slim ubuntu:26.04; fi
if ((portable)); then
  # Keep all shipped helpers and resources in place, not just the CLI pair.
  if [[ ! -x "$bins/float-desktop" || ! -d "$bins/factory" ]]; then
    echo 'expected extracted portable root' >&2
    exit 1
  fi
  mounts=(--mount "type=bind,src=$bins,dst=/opt/bin,readonly")
else
  mounts=(--mount "type=bind,src=$bins/floatctl,dst=/opt/bin/floatctl,readonly"
          --mount "type=bind,src=$bins/float-headless,dst=/opt/bin/float-headless,readonly")
fi
image="float-headless-check-$$:local"
trap 'docker image rm "$image" >/dev/null 2>&1 || true' EXIT
for base in "$@"; do
  dest="$out/${base//[:\/]/-}"
  mkdir "$dest"
  docker build -t "$image" --build-arg "BASE=$base" - <<'DOCKERFILE'
ARG BASE=debian:13-slim
FROM ${BASE}
RUN apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
    python3 libc-bin libstdc++6 libasound2t64 libdbus-1-3 && rm -rf /var/lib/apt/lists/*
DOCKERFILE
  # The CLI detaches its child; init reaps it even when PID 1 is our check script.
  docker run --rm --init --network none -i \
    "${mounts[@]}" \
    --mount "type=bind,src=$scripts/verify_installed_headless.py,dst=/verify.py,readonly" \
    --mount "type=bind,src=$dest,dst=/out" \
    "$image" sh -eu <<'CHECK'
unset DISPLAY WAYLAND_DISPLAY FLOAT_DESKTOP_BIN
test ! -e /dev/snd
cd /opt/bin
sha256sum floatctl float-headless > /out/sha256.txt
forbidden='lib(gtk|gdk|webkit2?gtk|javascriptcoregtk|soup)'
ldconfig -p > /out/cache.txt
if grep -Ei "$forbidden" /out/cache.txt; then exit 1; fi
ldd ./float-headless > /out/ldd.txt 2>&1 || { cat /out/ldd.txt; exit 1; }
if grep -Ei "$forbidden|not found" /out/ldd.txt; then exit 1; fi
# Only export the sanitized report; discovery, project and runtime logs stay ephemeral.
trap 'if test -f /smoke/report.json; then cp /smoke/report.json /out/; fi' EXIT
python3 /verify.py --headless-smoke --install-root /opt/bin --output /smoke
python3 -c 'import json, sys; sys.exit(json.load(open("/smoke/report.json"))["passed"] is not True)'
CHECK
done
