#!/usr/bin/env bash
# Wrap a trusted Linux portable archive without building Float DAW itself.
set -euo pipefail

if [[ $# != 3 || ! $2 =~ ^[0-9a-f]{64}$ ]]; then
  echo "usage: $0 PORTABLE.tar.gz EXPECTED_SHA256 NEW_OUTPUT_DIR" >&2
  exit 2
fi
archive=$1
expected=$2
out=$3
if [[ ! -f $archive || -e $out || -L $out ]]; then
  echo 'expected an existing archive and a new output directory' >&2
  exit 2
fi

here=$(cd -- "$(dirname -- "$0")" && pwd)
app=com.floatdaw.desktop
branch=experimental
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
stage=$work/manifest
mkdir -- "$stage"
cp -- "$archive" "$stage/portable.tar.gz"
actual=$(sha256sum <"$stage/portable.tar.gz")
if [[ ${actual%% *} != "$expected" ]]; then
  echo 'SHA-256 mismatch: refusing the portable archive' >&2
  exit 1
fi
if [[ $(flatpak --default-arch) != x86_64 ]]; then
  echo 'the experimental bundle build requires an x86_64 host and artifact' >&2
  exit 2
fi
cp -- "$here/$app."{json,desktop,metainfo.xml,conf} "$stage/"
cp -- "$here/../../apps/desktop/src-tauri/icons/128x128.png" "$stage/icon.png"
flatpak-builder --user --arch=x86_64 --default-branch="$branch" --sandbox \
  --disable-download --disable-rofiles-fuse --state-dir="$work/state" --repo="$work/repo" \
  "$work/build" "$stage/$app.json"
flatpak build-bundle --arch=x86_64 "$work/repo" "$work/float-daw.flatpak" "$app" "$branch"

mkdir -- "$out"
mv -- "$work/float-daw.flatpak" "$out/float-daw.flatpak"
(cd -- "$out" && sha256sum float-daw.flatpak >float-daw.flatpak.sha256)
printf 'Bundle: %s/float-daw.flatpak\n' "$out"
