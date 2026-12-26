#!/usr/bin/env bash
# `float-desktop <path>.floatproj` の形で起動すると、そのプロジェクトが開くことを検査する
# （Issue #139。Windows・Linux のファイル関連付けはこの形でアプリを起動する）。
#
#   scripts/verify-document-launch.sh --bin-dir <float-desktop と floatctl のあるディレクトリ> [--gui | --launcher <AppRun>]
#
# 手順:
#   1. 目印のトラックを持つプロジェクトを作って保存し、いったん終了する。
#   2. `floatctl launch <path>` で位置引数だけを渡して起動し、`state` が同じパスと目印を返すことを確かめる
#      （GUI なしの headless ランタイム。`--project` を使わない点が検査の核）。
#   3. `--gui` のとき、Desktop Entry の Exec（`float-desktop %f`）を `gio open` で実際に展開して
#      GUI 本体を起動し、同じことを確かめる。ファイルマネージャーのダブルクリックと同じ経路で、
#      deb 導入済みの Linux と DISPLAY（Xvfb で可）が要る。観測用に automation 旗だけを足す
#      ラッパーを PATH の先頭に置くが、文書パスの渡し方は変えない。
set -euo pipefail

usage="usage: $0 --bin-dir <dir> [--gui | --launcher <AppRun>]"
bin_dir=
gui=0
launcher=
while [[ $# -gt 0 ]]; do
  case $1 in
    --bin-dir)
      bin_dir=${2:?$usage}
      shift 2
      ;;
    --gui)
      gui=1
      shift
      ;;
    --launcher)
      launcher=$(realpath "${2:?$usage}")
      shift 2
      ;;
    *)
      echo "$usage" >&2
      exit 2
      ;;
  esac
done
[[ -n $bin_dir && (-z $launcher || ($gui -eq 0 && -x $launcher)) ]] || {
  echo "$usage" >&2
  exit 2
}
bin_dir=$(cd "$bin_dir" && pwd)
ctl=$bin_dir/floatctl
desktop=$bin_dir/float-desktop
[[ -x $ctl && -x $desktop ]] || {
  echo "floatctl and float-desktop must exist in $bin_dir" >&2
  exit 1
}

fail() {
  echo "FAIL: $*" >&2
  exit 1
}
ok() { echo "ok: $*"; }

work=$(mktemp -d)
launcher_pid=
cleanup() {
  # 失敗時にランタイムを残さない。project は単一ファイルなので -e で判定する。
  local discovery pid='' deadline=$((SECONDS + 60))
  discovery=$(find "${FLOAT_WORK_DIR:-$work/working}" -path '*/.floatdaw/automation.json' 2>/dev/null | head -n 1)
  if [[ -n $discovery ]]; then
    pid=$(python3 -I -c 'import json, sys; print(json.load(open(sys.argv[1]))["pid"])' "$discovery" 2>/dev/null || true)
  fi
  if [[ -n ${project:-} && -e ${project:-} ]]; then
    "$ctl" --project "$project" shutdown >/dev/null 2>&1 || true
  fi
  # 終了してセッションロックを手放すまで待ってから作業ディレクトリを消す。
  if [[ -n $pid ]]; then
    while kill -0 "$pid" 2>/dev/null; do
      if ((SECONDS >= deadline)); then
        echo "runtime (pid $pid) did not exit after shutdown; killing it" >&2
        kill -9 "$pid" 2>/dev/null || true
        break
      fi
      sleep 0.5
    done
  fi
  if [[ -n $launcher_pid ]]; then
    kill "$launcher_pid" 2>/dev/null || true
    wait "$launcher_pid" 2>/dev/null || true
  fi
  rm -rf "$work"
}
trap cleanup EXIT

# 設定を検証専用の場所へ閉じ込める。
export FLOAT_CONFIG_DIR=$work/config
# container は作業コピーへ展開されて開く。作業領域も検証専用にして、discovery を見つけやすくする。
export FLOAT_WORK_DIR=$work/working
mkdir -p "$FLOAT_CONFIG_DIR" "$FLOAT_WORK_DIR" "$work/docs"
# ダブルクリックされるパスは空白を含みうるので、検査にも空白を入れる。
project="$work/docs/Example Song.floatproj"
marker="Opened from document argument"

# 実行中のランタイムが、期待するパスと目印トラックを返すまで待つ。
wait_for_project() {
  local label=$1 deadline=$((SECONDS + 90)) state=
  while ((SECONDS < deadline)); do
    if [[ -n $launcher_pid ]] && ! kill -0 "$launcher_pid" 2>/dev/null; then
      fail "$label: launcher exited before the project was ready"
    fi
    if state=$("$ctl" --project "$project" state 2>/dev/null); then
      STATE=$state python3 -I - "$project" "$marker" "$label" <<'PY' && return 0
import json
import os
import sys

project, marker, label = sys.argv[1:4]
state = json.loads(os.environ["STATE"])
opened = state.get("project_path")
names = [track.get("name") for track in state.get("tracks", [])]
if not opened or os.path.realpath(opened) != os.path.realpath(project):
    sys.exit(f"{label}: runtime opened {opened!r}, expected {project!r}")
if marker not in names:
    sys.exit(f"{label}: marker track missing; tracks={names}")
print(f"ok: {label}: opened {opened}; tracks={names}")
PY
    fi
    sleep 1
  done
  fail "$label: runtime did not report the project within 90s"
}

# 実行中のランタイムの pid を、作業コピーの automation.json から読む。
runtime_pid() {
  local discovery
  discovery=$(find "$FLOAT_WORK_DIR" -path '*/.floatdaw/automation.json' | head -n 1)
  [[ -n $discovery ]] || fail "automation.json not found under $FLOAT_WORK_DIR"
  python3 -I -c 'import json, sys; print(json.load(open(sys.argv[1]))["pid"])' "$discovery"
}

# shutdown を送り、プロセスが終了してセッションロックを手放すまで待つ。
# RPC の応答が止まった時点ではロックが残っていて、次の起動が "would block" で失敗する。
shutdown_and_wait() {
  local pid deadline=$((SECONDS + 60))
  pid=$(runtime_pid)
  "$ctl" --project "$project" shutdown >/dev/null
  while kill -0 "$pid" 2>/dev/null; do
    ((SECONDS < deadline)) || fail "runtime (pid $pid) did not exit within 60s after shutdown"
    sleep 0.5
  done
}

# 1. 目印つきのプロジェクトを作る。利用者が開くのは単一ファイルの container なので、
#    空ファイルを先に作って --new-project に container として扱わせる（ADR-0108）。
: >"$project"
"$ctl" launch --project "$project" --new-project --no-audio --http-port 0 >/dev/null
"$ctl" --project "$project" add-track "$marker" >/dev/null
"$ctl" --project "$project" save_project '{}' >/dev/null
shutdown_and_wait
[[ -f $project ]] || fail "project is not a single file: $project"
[[ $(head -c 2 "$project") == PK ]] || fail "project file is not a container (no ZIP signature)"
ok "prepared container file $project ($(wc -c <"$project" | tr -d ' ') bytes)"

# 2. 位置引数だけで開く（--project なし）。
"$ctl" launch "$project" --no-audio --http-port 0 >/dev/null
wait_for_project "headless positional argument"
shutdown_and_wait

# 3. AppRun または Desktop Entry の Exec で GUI 本体を起動する。
if [[ -n $launcher ]]; then
  [[ -n ${DISPLAY:-}${WAYLAND_DISPLAY:-} ]] || fail '--launcher needs DISPLAY (run under xvfb-run)'
  "$launcher" "$project" --automation --automation-http-port 0 --no-audio &
  launcher_pid=$!
  wait_for_project 'extracted AppImage AppRun'
  [[ $(readlink -f "/proc/$(runtime_pid)/exe") == "$desktop" ]] || fail 'AppRun selected the wrong desktop binary'
  shutdown_and_wait
  wait "$launcher_pid"
  launcher_pid=
elif [[ $gui -eq 1 ]]; then
  command -v gio >/dev/null || fail "gio is required for --gui"
  [[ -n ${DISPLAY:-}${WAYLAND_DISPLAY:-} ]] || fail "--gui needs DISPLAY (run under xvfb-run)"
  shim=$work/shim
  mkdir -p "$shim"
  cat >"$shim/float-desktop" <<EOF
#!/bin/sh
# Exec=float-desktop %f の展開結果（文書パス）はそのまま渡し、観測用の旗だけを足す。
exec "$desktop" "\$@" --automation --automation-http-port 0 --no-audio
EOF
  chmod +x "$shim/float-desktop"
  XDG_CURRENT_DESKTOP=GNOME PATH="$shim:$PATH" gio open "$project"
  wait_for_project "gio open (Desktop Entry Exec %f)"
  shutdown_and_wait
fi

echo "document launch verified"
