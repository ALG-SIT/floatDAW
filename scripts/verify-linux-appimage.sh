#!/usr/bin/env bash
# Validate a trusted AppImage without using FUSE; run from a normal user account.
set -euo pipefail
usage="usage: $0 [--extract-only] <float-daw.AppImage> [adelay.vst3 fixture]"
extract_only=0
if [[ ${1:-} == --extract-only ]]; then
  extract_only=1
  shift
fi
image=$(realpath "${1:?$usage}")
fixture=${2:-}
((extract_only)) || fixture=$(realpath "${fixture:?$usage}")
scripts=$(cd "$(dirname "$0")" && pwd)
[[ -f $image && -x $image ]] || {
  echo "not an executable AppImage: $image" >&2
  exit 1
}
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cd "$work"
"$image" --appimage-extract >extract.log || {
  cat extract.log >&2
  exit 1
}
app=$work/squashfs-root
[[ -x $app/AppRun ]] || {
  echo "missing executable AppRun: $image" >&2
  exit 1
}
if ((extract_only)); then
  bash "$scripts/verify-linux-native-payload.sh" --layout "$app/usr"
else
  # Only the extracted AppRun uses bundled GUI libraries; CLI tools run from usr/bin.
  bash "$scripts/verify-linux-native-payload.sh" "$app/usr" "$fixture"
  xvfb-run -a bash "$scripts/verify-document-launch.sh" --bin-dir "$app/usr/bin" --launcher "$app/AppRun"
fi
printf 'AppImage extraction verified (no FUSE mount): %s\n' "$image"
