#!/usr/bin/env bash
# Stage exactly one of each new format without changing the deb/tar assets.
set -euo pipefail
bundle=${1:?expected Tauri bundle directory}
out=${2:?expected release directory}
[[ -d $out ]]
shopt -s nullglob
rpms=("$bundle/rpm/"*.rpm)
images=("$bundle/appimage/"*.AppImage)
if [[ ${#rpms[@]} -ne 1 || ! -f ${rpms[0]} || ! -s ${rpms[0]} ]]; then
  echo 'expected exactly one non-empty RPM in bundle/rpm' >&2
  exit 1
fi
if [[ ${#images[@]} -ne 1 || ! -f ${images[0]} || ! -s ${images[0]} || ! -x ${images[0]} ]]; then
  echo 'expected exactly one AppImage (non-empty and executable) in bundle/appimage' >&2
  exit 1
fi
for source in "${rpms[0]}" "${images[0]}"; do
  name=${source##*/}
  # GitHub Release replaces spaces in asset names with periods. Checksum the
  # public filename, not the raw Tauri filename.
  name=${name// /.}
  cp --preserve=mode -- "$source" "$out/$name"
  (
    cd "$out"
    sha256sum -- "$name" >"$name.sha256"
    sha256sum --check -- "$name.sha256"
  )
done
