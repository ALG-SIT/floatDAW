#!/usr/bin/env bash
# Package a trusted Tauri .deb from this checkout, without installing it.
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
deb=${1:?expected Float DAW deb}
out=${2:?expected output directory}
if [[ $(dpkg-deb -f "$deb" Package) != float-daw ]]; then
  echo 'expected a float-daw package' >&2
  exit 1
fi
version=$(dpkg-deb -f "$deb" Version)
arch=$(dpkg-deb -f "$deb" Architecture)
name="float-daw-$version-linux-$arch"
mkdir -p "$out"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
dpkg-deb -x "$deb" "$work/pkg"
app="$work/$name"
mkdir "$app"
for bin in float-desktop float-headless floatctl float-plugin-host float-vst3-scanner float-mp3-encoder; do
  src="$work/pkg/usr/bin/$bin"
  [[ -x $src ]] || {
    echo "missing or non-executable in deb: usr/bin/$bin" >&2
    exit 1
  }
  mv "$src" "$app/"
done
# Take the notices from the deb too, so a deb without them fails here.
mv "$work/pkg/usr/lib/Float DAW/"{factory,third-party,LICENSE,NOTICE,third-party-notices} "$app/"
cp "$root/docs/linux_portable.md" "$app/README.md"
tar --owner=0 --group=0 -czf "$work/$name.tar.gz" -C "$work" "$name"
mv "$work/$name.tar.gz" "$out/"
(cd "$out" && sha256sum "$name.tar.gz" >"$name.tar.gz.sha256")
