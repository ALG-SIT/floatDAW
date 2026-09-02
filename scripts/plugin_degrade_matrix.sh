#!/usr/bin/env bash
# Plug-in degrade matrix: prove the DAW keeps playing (dry signal passes, health surfaces
# "unavailable", no crash) when each foreign plug-in backend is missing.
#
# Usage: scripts/plugin_degrade_matrix.sh [--bin-dir target/debug] [--work DIR] [--keep]
# Requires: float-desktop, floatctl, float-audio-lab built (cargo build -p float-desktop -p float-tools --bins).
set -euo pipefail

BIN_DIR="target/debug"
WORK=""
KEEP=0
while [ $# -gt 0 ]; do
  case "$1" in
    --bin-dir) BIN_DIR="$2"; shift 2 ;;
    --work) WORK="$2"; shift 2 ;;
    --keep) KEEP=1; shift ;;
    *) echo "unknown argument: $1" >&2; exit 2 ;;
  esac
done
[ -n "$WORK" ] || WORK="$(mktemp -d -t float-degrade)"
mkdir -p "$WORK"
CTL="$BIN_DIR/floatctl"
LAB="$BIN_DIR/float-audio-lab"
export FLOAT_CONFIG_DIR="$WORK/config"

cleanup() {
  pkill -f "float-desktop --headless --project $WORK" >/dev/null 2>&1 || true
  [ "$KEEP" = 1 ] || rm -rf "$WORK"
}
trap cleanup EXIT

json_num() { # $1=json $2=key → first numeric value
  printf '%s' "$1" | tr -d '\n' | sed -n "s/.*\"$2\"[[:space:]]*:[[:space:]]*\([-0-9.e]*\).*/\1/p" | head -n1
}

SRC="$WORK/src.wav"
"$LAB" synth --out "$SRC" --freq 440 --seconds 2 --amplitude 0.5 >/dev/null

FAIL=0
for DISABLED in none clap vst3 au all; do
  for BACKEND in clap vst3 au; do
    case "$BACKEND" in
      clap) PLUGIN="clap:org.floatdaw.degrade-probe" ;;
      vst3) PLUGIN="vst3:dev.steinberg.again" ;;
      au)   PLUGIN="au:aufx:dgpr:flot" ;;
    esac
    PROJ="$WORK/p-$DISABLED-$BACKEND.floatproj"
    if [ "$DISABLED" = none ]; then unset FLOAT_DISABLED_PLUGIN_BACKENDS; else export FLOAT_DISABLED_PLUGIN_BACKENDS="$DISABLED"; fi
    "$CTL" launch --project "$PROJ" --new-project --no-audio >/dev/null
    C="$CTL --project $PROJ"
    $C import_media_new_track "{\"path\":\"$SRC\",\"start_sample\":0,\"job_id\":\"j\"}" >/dev/null
    $C wait_revision '{"min_revision":1,"timeout_ms":15000}' >/dev/null
    TRACK=$($C state | tr -d '\n' | sed -n 's/.*"track_id"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' | head -n1)
    INSTANCE=$( (uuidgen 2>/dev/null || cat /proc/sys/kernel/random/uuid) | tr 'A-Z' 'a-z')
    # Inserting a foreign effect never fails the batch: availability is a graph-compile concern.
    $C apply_batch "{\"batch\":{\"label\":\"probe\",\"commands\":[{\"kind\":\"insert_effect\",\"payload\":{\"track\":\"$TRACK\",\"instance\":\"$INSTANCE\",\"plugin_id\":\"$PLUGIN\",\"at\":0}}]}}" >/dev/null
    $C seek 0 >/dev/null; $C play >/dev/null
    REPORT=$($C capture "$WORK/cap-$DISABLED-$BACKEND.wav" --seconds 0.5)
    $C stop >/dev/null
    STATE=$($C state)
    $C shutdown >/dev/null
    PEAK=$(json_num "$REPORT" peak)
    DROPPED=$(json_num "$REPORT" dropped_samples)
    NONFINITE=$(json_num "$REPORT" non_finite)
    HEALTH=$(printf '%s' "$STATE" | tr -d '\n' | grep -o '"plugin_health"[^]]*]' | head -n1)
    OK=1
    awk "BEGIN{exit !($PEAK > 0.3)}" || OK=0
    [ "$DROPPED" = "0" ] || OK=0
    [ "$NONFINITE" = "0" ] || OK=0
    # A bypassed backend must be visible to the UI/agent as an unavailable instance.
    if [ "$DISABLED" = all ] || [ "$DISABLED" = "$BACKEND" ]; then
      printf '%s' "$HEALTH" | grep -qi '"status"[[:space:]]*:[[:space:]]*"unavailable"' || { echo "  health did not report unavailable" >&2; OK=0; }
    fi
    if [ "$OK" = 1 ]; then
      echo "PASS disabled=$DISABLED effect=$BACKEND peak=$PEAK health=${HEALTH:0:120}"
    else
      echo "FAIL disabled=$DISABLED effect=$BACKEND peak=$PEAK dropped=$DROPPED non_finite=$NONFINITE health=${HEALTH:0:200}" >&2
      FAIL=1
    fi
  done
done
[ "$FAIL" = 0 ] && echo "plugin degrade matrix: all combinations passed"
exit $FAIL
