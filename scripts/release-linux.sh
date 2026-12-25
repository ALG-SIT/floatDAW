#!/usr/bin/env bash
# 1つの信頼できるdebからLinux配布物・チェックサム・受け入れ試験をまとめて作る。
# CI の Release workflow の linux-portable job と同じ手順をローカルで再現する。
# ランタイムライブラリ（GTK 3、WebKitGTK 4.1、ALSA）と Python 3.12 が入った
# 環境で一般ユーザーとして実行する。配信（公開）はこの手順に含まない。
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
usage="usage: scripts/release-linux.sh <float-daw deb> <empty output directory>"
deb=${1:?$usage}
out=${2:?$usage}
[[ -f $deb ]] || {
  echo "deb not found: $deb" >&2
  exit 1
}
if [[ -e $out ]]; then
  [[ -d $out ]] || {
    echo "output path is not a directory: $out" >&2
    exit 1
  }
  [[ -z $(ls -A "$out") ]] || {
    echo "output directory is not empty: $out" >&2
    exit 1
  }
else
  mkdir -p "$out"
fi

# package-linux.sh がdebの内容を検査し、展開版tar.gzとチェックサムを作る。
bash "$root/scripts/package-linux.sh" "$deb" "$out"
version=$(dpkg-deb -f "$deb" Version)
arch=$(dpkg-deb -f "$deb" Architecture)
archive="float-daw-$version-linux-$arch.tar.gz"
[[ -f $out/$archive && -f $out/$archive.sha256 ]] || {
  echo "expected archive and checksum in $out" >&2
  exit 1
}

# 配布物はdebと展開版の両方とし、それぞれにチェックサムを付ける。
# 受け入れ試験の前に、package-linux.shが生成したチェックサムで展開版の完全性を確認する。
deb_name=${deb##*/}
# Keep the checksum valid under GitHub Release's existing Float.DAW_* name.
deb_name=${deb_name// /.}
cp "$deb" "$out/$deb_name"
(cd "$out" && sha256sum -c "$archive.sha256")
(cd "$out" && sha256sum -- "$deb_name" >"$deb_name.sha256")

# 展開後の受け入れ試験。レポートは未使用の絶対パスへ書き出す。
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
bash "$root/scripts/test-linux-portable.sh" "$out/$archive" "$work/acceptance"
mkdir "$out/acceptance"
cp -r "$work/acceptance"/. "$out/acceptance/"
python3 - "$out/acceptance/report.json" <<'PY'
import json
import sys

with open(sys.argv[1], encoding='utf-8') as report_file:
    report = json.load(report_file)
print('acceptance passed: %s' % report.get('passed'))
if report.get('passed') is not True:
    sys.exit(1)
PY

echo 'release directory:'
ls -l "$out"
