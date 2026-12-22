#!/usr/bin/env bash
# Run as a regular user with the runtime libraries and Python installed.
set -euo pipefail
scripts=$(cd "$(dirname "$0")" && pwd)
if [[ ${2:-} != /* ]]; then
  echo 'expected absolute report directory' >&2
  exit 2
fi
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir "$work/Float DAW" "$work/cwd"
tar -xzf "${1:?expected portable archive}" -C "$work/Float DAW" --strip-components=1
cd "$work/cwd"
app="$work/Float DAW"
for file in LICENSE NOTICE README.md factory/demos/kaleido/demo.json third-party-notices/lucide.txt; do
  test -s "$app/$file" || {
    echo "missing $file" >&2
    exit 1
  }
done
[[ -x "$app/float-headless" ]] || {
  echo 'missing or non-executable float-headless' >&2
  exit 1
}
unset DISPLAY WAYLAND_DISPLAY
"$app/floatctl" guide >/dev/null
python3 "$scripts/verify_installed_headless.py" --install-root "$app" --expect-runtime float-headless --output "${2:?expected new absolute report directory}"
