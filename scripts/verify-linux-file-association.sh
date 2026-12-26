#!/usr/bin/env bash
# Linux で .floatproj の関連付けが働くことを検査する（Issue #139）。
# Release workflow の linux-portable job と同じ手順をローカルでも実行できる。
#
#   scripts/verify-linux-file-association.sh --install-deb <float-daw deb>
#       deb を apt で導入してから、導入後の実システムを検査する（CI・Ubuntu 実機向け。
#       sudo か root が要る。dpkg trigger による MIME DB / mimeinfo.cache の更新も含めて確かめる）。
#   scripts/verify-linux-file-association.sh --root <パッケージを展開したディレクトリ>
#       `dpkg-deb -x` の出力など、usr/share/applications と usr/share/mime/packages を持つ木を
#       使い捨ての XDG ディレクトリへ置いて検査する。システムを変更しない（root 不要）。
#   scripts/verify-linux-file-association.sh --system
#       すでに deb を導入済みのシステムを検査する。
#   scripts/verify-linux-file-association.sh --system-rpm
#       すでに RPM を導入済みのシステムを検査する。
#
# 検査項目（Issue #139 の完了条件）:
#   1. `xdg-mime query filetype <x.floatproj>` が application/x-floatdaw-project を返す
#   2. `xdg-mime query default application/x-floatdaw-project` が Float DAW の Desktop Entry を返す
#   3. その Exec にファイル引数（%f か %F）があり、実行ファイルが存在する
#   4. `desktop-file-validate` が通る
# 必要なコマンド: xdg-mime（xdg-utils）、gio（libglib2.0-bin）、desktop-file-validate と
# update-desktop-database（desktop-file-utils）、update-mime-database（shared-mime-info）。
set -euo pipefail

MIME_TYPE=application/x-floatdaw-project
usage="usage: $0 --install-deb <deb> | --root <dir> | --system | --system-rpm"
mode=${1:?$usage}
arg=${2:-}

fail() {
  echo "FAIL: $*" >&2
  exit 1
}
ok() { echo "ok: $*"; }

as_root() {
  if [[ $(id -u) -eq 0 ]]; then "$@"; else sudo "$@"; fi
}

for tool in xdg-mime gio desktop-file-validate; do
  command -v "$tool" >/dev/null || fail "required command is missing: $tool"
done

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
root=
desktop_file=
case $mode in
  --install-deb)
    deb=${arg:?$usage}
    [[ -f $deb ]] || fail "deb not found: $deb"
    # trigger（MIME DB と mimeinfo.cache の更新）を起こす側のパッケージを先に入れる。
    as_root apt-get install -y --no-install-recommends \
      shared-mime-info desktop-file-utils xdg-utils libglib2.0-bin >/dev/null
    as_root apt-get install -y --no-install-recommends "$(readlink -f "$deb")" >/dev/null
    [[ $(dpkg-query -W -f='${Package}' float-daw) == float-daw ]] || fail "float-daw is not installed"
    desktop_file=$(dpkg -L float-daw | grep -E '^/usr/share/applications/[^/]+\.desktop$' || true)
    ;;
  --system)
    desktop_file=$(dpkg -L float-daw 2>/dev/null | grep -E '^/usr/share/applications/[^/]+\.desktop$' || true)
    [[ -n $desktop_file ]] || desktop_file=/usr/share/applications/Float\ DAW.desktop
    ;;
  --system-rpm)
    # Match the installed entry, not a desktop file left in the source checkout.
    files=$(rpm -ql float-daw) || fail 'float-daw RPM is not installed'
    desktop_file=$(grep -E '^/usr/share/applications/[^/]+\.desktop$' <<<"$files") || fail 'RPM Desktop Entry missing'
    ;;
  --root)
    root=$(readlink -f "${arg:?$usage}")
    share=$work/share
    mkdir -p "$share/applications" "$share/mime/packages" "$work/home" "$work/config"
    cp "$root"/usr/share/applications/*.desktop "$share/applications/"
    cp "$root"/usr/share/mime/packages/*.xml "$share/mime/packages/"
    command -v update-mime-database >/dev/null || fail "update-mime-database is missing"
    command -v update-desktop-database >/dev/null || fail "update-desktop-database is missing"
    update-mime-database "$share/mime"
    update-desktop-database "$share/applications"
    export XDG_DATA_DIRS=$share XDG_DATA_HOME=$work/home XDG_CONFIG_HOME=$work/config XDG_CONFIG_DIRS=$work/config
    # GIO は Exec の実行ファイルが PATH に無いアプリを登録済みと見なさない。
    export PATH=$root/usr/bin:$PATH
    desktop_file=$(find "$share/applications" -maxdepth 1 -name '*.desktop' | head -n 1)
    ;;
  *) fail "$usage" ;;
esac
[[ -n $desktop_file && -f $desktop_file ]] || fail "Float DAW Desktop Entry not found: ${desktop_file:-<none>}"
desktop_id=$(basename "$desktop_file")
echo "desktop entry: $desktop_file"

# GNOME 環境の xdg-mime は gio 経由で shared-mime-info を引く。ファイルマネージャーも同じ経路。
export XDG_CURRENT_DESKTOP=GNOME

sample="$work/Example Song.floatproj"
printf '{}' >"$sample"

# 1. ファイル名から MIME 型が決まる。
filetype=$(xdg-mime query filetype "$sample")
[[ $filetype == "$MIME_TYPE" ]] || fail "xdg-mime query filetype returned '$filetype', expected $MIME_TYPE"
ok "xdg-mime query filetype -> $filetype"

# 2. その MIME 型の既定アプリが Float DAW の Desktop Entry になる。
default_app=$(xdg-mime query default "$MIME_TYPE")
[[ $default_app == "$desktop_id" ]] || fail "xdg-mime query default returned '$default_app', expected '$desktop_id'"
ok "xdg-mime query default -> $default_app"

# 3. Exec にファイル引数があり、実行ファイルがある。
grep -qE "^MimeType=(.*;)?$MIME_TYPE(;.*)?$" "$desktop_file" || fail "MimeType does not list $MIME_TYPE"
exec_line=$(sed -n 's/^Exec=//p' "$desktop_file")
[[ -n $exec_line ]] || fail "Exec is missing"
[[ $(printf '%s\n' "$exec_line" | wc -l) -eq 1 ]] || fail "Exec appears more than once"
read -r -a exec_words <<<"$exec_line"
file_arg=
for word in "${exec_words[@]:1}"; do
  if [[ $word == %f || $word == %F ]]; then file_arg=$word; fi
done
[[ -n $file_arg ]] || fail "Exec has no file argument (%f or %F): $exec_line"
ok "Exec has $file_arg: $exec_line"
exe_name=${exec_words[0]//\"/}
exe_path=$exe_name
[[ $exe_name == /* ]] || exe_path=$(command -v "$exe_name" || true)
if [[ -n $exe_path && -x $exe_path ]]; then
  ok "Exec binary exists: $exe_path"
elif [[ -n $root && ! -e $root/usr/bin/$exe_name ]]; then
  echo "note: $exe_name is not in the given tree; binary existence not checked"
else
  fail "Exec binary not found or not executable: $exe_name"
fi

# 4. Desktop Entry が仕様に合う。
desktop-file-validate "$desktop_file" || fail "desktop-file-validate rejected $desktop_file"
ok "desktop-file-validate"

# 5. GIO から見て、ファイルを引数に渡せるアプリとして登録されている（#124 の検証と同じ観点）。
if python3 -c 'import gi; gi.require_version("Gio", "2.0")' 2>/dev/null; then
  python3 - "$desktop_id" <<'PY'
import sys

import gi

gi.require_version("Gio", "2.0")
from gi.repository import Gio

app = Gio.DesktopAppInfo.new(sys.argv[1])
if app is None:
    sys.exit("FAIL: Gio.DesktopAppInfo.new(%r) returned None" % sys.argv[1])
if not app.supports_files():
    sys.exit("FAIL: Gio.DesktopAppInfo.supports_files() is false")
print("ok: Gio.DesktopAppInfo supports_files=True supports_uris=%s" % app.supports_uris())
PY
else
  echo "note: python3-gi is not installed; Gio.DesktopAppInfo check skipped"
fi

echo "file association verified: $desktop_id"
