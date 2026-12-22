#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
BIN_DIR="target/debug"
WORK_DIR=""
KEEP=0
EXPECT_HEADLESS=0

while (($#)); do
  case "$1" in
    --bin-dir) BIN_DIR=${2:?--bin-dir requires DIR}; shift 2 ;;
    --work) WORK_DIR=${2:?--work requires DIR}; shift 2 ;;
    --expect-headless) EXPECT_HEADLESS=1; shift ;;
    --keep) KEEP=1; shift ;;
    *) echo "agent_accept.sh: unknown option: $1" >&2; exit 2 ;;
  esac
done

case "$BIN_DIR" in
  /*) ;;
  *) BIN_DIR="$ROOT_DIR/$BIN_DIR" ;;
esac
if [[ -z "$WORK_DIR" ]]; then
  WORK_DIR=$(mktemp -d "${TMPDIR:-/tmp}/float-agent-accept.XXXXXX")
  CREATED_WORK=1
else
  mkdir -p "$WORK_DIR"
  CREATED_WORK=0
fi
# Git Bash on Windows: native binaries do not understand MSYS paths embedded in
# JSON params (e.g. /tmp/...), so hand them mixed-style C:/... paths instead.
if command -v cygpath >/dev/null 2>&1; then
  WORK_DIR=$(cygpath -m "$WORK_DIR")
fi

PROJECT="$WORK_DIR/project"
CONFIG="$WORK_DIR/config"
INPUT="$WORK_DIR/input.wav"
LAUNCH_OUT="$WORK_DIR/launch.json"
CAPTURE="$WORK_DIR/capture.wav"
CAPTURE_JSON="$WORK_DIR/capture.json"
ANALYZE_JSON="$WORK_DIR/analyze.json"
DISCOVERY="$PROJECT/.floatdaw/automation.json"
FLOATCTL="$BIN_DIR/floatctl"
AUDIO_LAB="$BIN_DIR/float-audio-lab"
LAUNCHED=0

fail() { echo "agent_accept.sh: $*" >&2; exit 1; }
cleanup() {
  if ((LAUNCHED)); then
    FLOAT_CONFIG_DIR="$CONFIG" "$FLOATCTL" --project "$PROJECT" shutdown >/dev/null 2>&1 || true
    if [[ -f "$DISCOVERY" ]]; then
      PID=$(sed -n 's/.*"pid"[[:space:]]*:[[:space:]]*\([0-9][0-9]*\).*/\1/p' "$DISCOVERY" | head -n 1)
      if [[ -n "${PID:-}" ]]; then
        if command -v taskkill >/dev/null 2>&1; then
          # The discovery pid is a Windows pid, which MSYS `kill` cannot address.
          MSYS2_ARG_CONV_EXCL='*' taskkill /PID "$PID" /F >/dev/null 2>&1 || true
        else
          kill "$PID" 2>/dev/null || true
        fi
      fi
    fi
  fi
  if ((CREATED_WORK)) && ((KEEP == 0)); then
    rm -rf "$WORK_DIR"
  fi
}
trap cleanup EXIT INT TERM

[[ -x "$FLOATCTL" ]] || fail "missing $FLOATCTL (cargo build -p float-desktop -p float-runtime -p float-tools --bins)"
[[ -x "$AUDIO_LAB" ]] || fail "missing $AUDIO_LAB (build float-tools first)"

cd "$ROOT_DIR"
"$AUDIO_LAB" synth --out "$INPUT" --freq 440 --seconds 12 --sample-rate 48000 --amplitude 0.5 --channels 1 --kind sine >/dev/null
# Redirect to a file rather than capturing with $(...): on Windows the detached
# runtime inherits floatctl's stdout handle, so a captured pipe never reaches EOF.
LAUNCHED=1
FLOAT_CONFIG_DIR="$CONFIG" "$FLOATCTL" launch --project "$PROJECT" --new-project --no-audio --http-port 0 >"$LAUNCH_OUT"
LAUNCH_JSON=$(<"$LAUNCH_OUT")
rm -f "$LAUNCH_OUT"
if ((EXPECT_HEADLESS)); then
  python3 -c '
import json, sys
from pathlib import Path
from scripts.verify_installed_headless import verify_runtime
print("runtime:", verify_runtime(json.load(sys.stdin)["pid"], Path(sys.argv[1])))
' "$BIN_DIR/float-headless" <<<"$LAUNCH_JSON"
fi
mkdir -p "$CONFIG"
for _ in {1..50}; do [[ -f "$DISCOVERY" ]] && break; sleep 0.1; done
[[ -f "$DISCOVERY" ]] || fail "headless runtime did not publish discovery"
TOKEN=$(sed -n 's/.*"token"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' <<<"$LAUNCH_JSON" | head -n 1)
HTTP_URL=$(sed -n 's/.*"http_url"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' <<<"$LAUNCH_JSON" | head -n 1)
[[ -n "$TOKEN" && -n "$HTTP_URL" ]] || fail "launch discovery lacks token/http_url"

FLOAT_CONFIG_DIR="$CONFIG" "$FLOATCTL" --project "$PROJECT" add-track "Acceptance track" >/dev/null
FLOAT_CONFIG_DIR="$CONFIG" "$FLOATCTL" --project "$PROJECT" import_media_new_track \
  "{\"path\":\"$INPUT\",\"start_sample\":0,\"job_id\":\"agent-accept\"}" >/dev/null
FLOAT_CONFIG_DIR="$CONFIG" "$FLOATCTL" --project "$PROJECT" wait_revision \
  '{"min_revision":2,"timeout_ms":10000}' >/dev/null
number() {
  local field=$1
  shift
  sed -n "s/.*\"$field\"[[:space:]]*:[[:space:]]*\([-+0-9.eE]*\).*/\1/p" "$@" | head -n 1
}
http_invoke() {
  curl --fail --silent --show-error --max-time "$2" -X POST \
    -H "Authorization: Bearer $TOKEN" -H 'Content-Type: application/json' \
    --data '{}' "$HTTP_URL/invoke/$1"
}
captured_samples() {
  local status samples
  status=$(http_invoke capture_status "$1") || return 1
  samples=$(number captured_samples <<<"$status")
  [[ "$samples" =~ ^[0-9]+$ ]] || return 1
  printf '%s\n' "$samples"
}

MIN_FRAMES=40000
# The tap counts interleaved stereo samples over its lifetime. Measure the
# delta from before capture_start, not how many callbacks fit in a wall second.
BASE_SAMPLES=$(captured_samples 10) || fail "could not read initial capture status"
FLOAT_CONFIG_DIR="$CONFIG" "$FLOATCTL" --project "$PROJECT" seek 0 >/dev/null
FLOAT_CONFIG_DIR="$CONFIG" "$FLOATCTL" --project "$PROJECT" play >/dev/null
FLOAT_CONFIG_DIR="$CONFIG" "$FLOATCTL" --project "$PROJECT" capture_start \
  "{\"path\":\"$CAPTURE\"}" >/dev/null
# This is a functional smoke test, not a pacing gate: macOS's null backend
# drops late blocks instead of catching up, so wall-clock rate is only logged.
# The input clip (12 s) outlasts the deadline so the capture never reaches its tail.
CAPTURE_STARTED=$SECONDS
DEADLINE=$((SECONDS + 10))
CAPTURED=0
while (( (REMAINING = DEADLINE - SECONDS) > 0 )); do
  TOTAL_SAMPLES=$(captured_samples "$REMAINING") || fail "could not read capture progress"
  CAPTURED=$((TOTAL_SAMPLES - BASE_SAMPLES))
  ((CAPTURED >= MIN_FRAMES * 2)) && break
  sleep 0.05
done
FLOAT_CONFIG_DIR="$CONFIG" "$FLOATCTL" --project "$PROJECT" capture_stop '{}' >"$CAPTURE_JSON"
FLOAT_CONFIG_DIR="$CONFIG" "$FLOATCTL" --project "$PROJECT" stop >/dev/null
((CAPTURED >= MIN_FRAMES * 2)) || fail "capture did not reach $MIN_FRAMES frames within 10 seconds ($CAPTURED stereo samples): $(<"$CAPTURE_JSON")"
echo "capture reached $((CAPTURED / 2)) frames after ~$((SECONDS - CAPTURE_STARTED)) s of wall time" >&2
"$AUDIO_LAB" analyze --wav "$CAPTURE" --kind full --report-json "$ANALYZE_JSON" >/dev/null

[[ "$(number dropped_samples "$CAPTURE_JSON")" == 0 ]] || fail "dropped_samples is not zero"
[[ "$(number non_finite "$CAPTURE_JSON")" == 0 ]] || fail "non_finite is not zero"
PEAK=$(number peak "$CAPTURE_JSON")
FRAMES=$(number frames "$CAPTURE_JSON")
DISCONT=$(number discontinuities "$ANALYZE_JSON")
awk -v v="$PEAK" 'BEGIN { exit !(v >= 0.45 && v <= 0.55) }' || fail "peak is outside 0.45..0.55: $PEAK"
awk -v v="$FRAMES" -v min="$MIN_FRAMES" 'BEGIN { exit !(v >= min) }' || fail "frames is below $MIN_FRAMES: $FRAMES"
[[ "$DISCONT" == 0 ]] || fail "discontinuities is not zero: $DISCONT"

QUERY=$(http_invoke query_state 10)
grep -q '"result"' <<<"$QUERY" || fail "HTTP query_state response lacks result"

FLOAT_CONFIG_DIR="$CONFIG" "$FLOATCTL" --project "$PROJECT" shutdown >/dev/null
LAUNCHED=0
for _ in {1..50}; do
  [[ ! -f "$DISCOVERY" ]] && break
  sleep 0.1
done
[[ ! -f "$DISCOVERY" ]] || fail "automation discovery file remains after shutdown"
echo "agent acceptance passed: peak=$PEAK frames=$FRAMES discontinuities=$DISCONT work=$WORK_DIR"
