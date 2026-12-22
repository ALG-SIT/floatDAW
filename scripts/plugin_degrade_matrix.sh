#!/usr/bin/env bash
# Plug-in degrade matrix: prove the DAW keeps playing (dry signal passes, health surfaces
# "unavailable", no crash) when each foreign plug-in backend is missing.
#
# Usage: scripts/plugin_degrade_matrix.sh [--bin-dir target/debug] [--work DIR] [--keep]
# Requires: python3; float-headless, float-desktop, floatctl, float-audio-lab built
# (cargo build -p float-desktop -p float-runtime -p float-tools --bins). floatctl launch prefers the
# float-headless next to it, so a stale one from an earlier build would be the binary under test.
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
FIXTURES="$(cd "$(dirname "$0")" && pwd)/fixtures"
# The engine refuses to insert an external CLAP until it can host one (ADR-0142, #128), so the
# CLAP rows open a project that already contains one (the probe is the only effect, on the
# content track or on Master). Regenerate the fixtures by saving such a project with the app and
# rewriting the plug-in id; project.json's blake3 goes in manifests/current.json.
CLAP_INSTANCE="00000000-0000-4000-8000-0000000000c1"

cleanup() {
  pkill -f "float-(headless|desktop) --headless --project $WORK" >/dev/null 2>&1 || true
  [ "$KEEP" = 1 ] || rm -rf "$WORK"
}
trap cleanup EXIT

json_num() { # $1=json $2=key → first numeric value
  printf '%s' "$1" | tr -d '\n' | sed -n "s/.*\"$2\"[[:space:]]*:[[:space:]]*\([-0-9.e]*\).*/\1/p" | head -n1
}

# Music projects expose an explicit Master track before content tracks, so pick tracks and
# health by kind/instance from parsed JSON instead of the first match in the text.
track_of_kind() { # stdin=state json, $1=content|master → track_id
  python3 -c '
import json, sys
want = sys.argv[1]
tracks = json.load(sys.stdin).get("tracks", [])
ids = [t["track_id"] for t in tracks if (t.get("kind") == "master") == (want == "master")]
print(ids[0] if ids else "")
' "$1"
}
instance_health() { # stdin=state json, $1=instance → compact plugin_health entries for it
  python3 -c '
import json, sys
instance = sys.argv[1]
entries = [e for t in json.load(sys.stdin).get("tracks", []) for e in t.get("plugin_health", [])
           if e.get("instance_id") == instance]
print(json.dumps(entries, separators=(",", ":")))
' "$1"
}

SRC="$WORK/src.wav"
"$LAB" synth --out "$SRC" --freq 440 --seconds 2 --amplitude 0.5 >/dev/null

FAIL=0
# The Master insert rows prove an unavailable processor on the Music Master bus also
# degrades to dry signal with health, not only a content-track insert.
for CASE in none clap vst3 au all all:master; do
  DISABLED="${CASE%%:*}"
  TARGET=content
  [ "$CASE" = "${CASE#*:}" ] || TARGET="${CASE#*:}"
  for BACKEND in clap vst3 au; do
    case "$BACKEND" in
      clap) PLUGIN="clap:org.floatdaw.degrade-probe" ;;
      vst3) PLUGIN="vst3:dev.steinberg.again" ;;
      au)   PLUGIN="au:aufx:dgpr:flot" ;;
    esac
    PROJ="$WORK/p-$DISABLED-$TARGET-$BACKEND.floatproj"
    if [ "$DISABLED" = none ]; then unset FLOAT_DISABLED_PLUGIN_BACKENDS; else export FLOAT_DISABLED_PLUGIN_BACKENDS="$DISABLED"; fi
    if [ "$BACKEND" = clap ]; then
      cp -R "$FIXTURES/plugin_degrade_clap_$TARGET.floatproj" "$PROJ"
      "$CTL" launch --project "$PROJ" --no-audio >/dev/null
      C="$CTL --project $PROJ"
      TRACK=$($C state | track_of_kind content)
      REV=$($C state | python3 -c 'import json, sys; print(json.load(sys.stdin)["revision"])')
      $C import_media_to_track "{\"path\":\"$SRC\",\"track_id\":\"$TRACK\",\"start_sample\":0,\"job_id\":\"j\"}" >/dev/null
      $C wait_revision "{\"min_revision\":$((REV + 1)),\"timeout_ms\":15000}" >/dev/null
      INSTANCE="$CLAP_INSTANCE"
    else
      "$CTL" launch --project "$PROJ" --new-project --no-audio >/dev/null
      C="$CTL --project $PROJ"
      $C import_media_new_track "{\"path\":\"$SRC\",\"start_sample\":0,\"job_id\":\"j\"}" >/dev/null
      $C wait_revision '{"min_revision":1,"timeout_ms":15000}' >/dev/null
      TRACK=$($C state | track_of_kind "$TARGET")
      if [ -z "$TRACK" ]; then
        $C shutdown >/dev/null
        if [ "$TARGET" = master ]; then # Legacy projects have no explicit Master track.
          echo "SKIP disabled=$DISABLED target=master effect=$BACKEND: no Master track"
        else
          echo "FAIL disabled=$DISABLED target=$TARGET effect=$BACKEND: no $TARGET track in state" >&2
          FAIL=1
        fi
        continue
      fi
      INSTANCE=$( (uuidgen 2>/dev/null || cat /proc/sys/kernel/random/uuid) | tr 'A-Z' 'a-z')
      # Inserting a foreign effect never fails the batch: availability is a graph-compile concern.
      $C apply_batch "{\"batch\":{\"label\":\"probe\",\"commands\":[{\"kind\":\"insert_effect\",\"payload\":{\"track\":\"$TRACK\",\"instance\":\"$INSTANCE\",\"plugin_id\":\"$PLUGIN\",\"at\":0}}]}}" >/dev/null
    fi
    $C seek 0 >/dev/null; $C play >/dev/null
    REPORT=$($C capture "$WORK/cap-$DISABLED-$TARGET-$BACKEND.wav" --seconds 0.5)
    $C stop >/dev/null
    STATE=$($C state)
    $C shutdown >/dev/null
    PEAK=$(json_num "$REPORT" peak)
    DROPPED=$(json_num "$REPORT" dropped_samples)
    NONFINITE=$(json_num "$REPORT" non_finite)
    HEALTH=$(printf '%s' "$STATE" | instance_health "$INSTANCE")
    OK=1
    awk "BEGIN{exit !($PEAK > 0.3)}" || OK=0
    [ "$DROPPED" = "0" ] || OK=0
    [ "$NONFINITE" = "0" ] || OK=0
    # A bypassed backend must be visible to the UI/agent as an unavailable instance.
    if [ "$DISABLED" = all ] || [ "$DISABLED" = "$BACKEND" ]; then
      printf '%s' "$HEALTH" | grep -q '"status":"unavailable"' || { echo "  health did not report unavailable" >&2; OK=0; }
    fi
    if [ "$OK" = 1 ]; then
      echo "PASS disabled=$DISABLED target=$TARGET effect=$BACKEND peak=$PEAK health=${HEALTH:0:120}"
    else
      echo "FAIL disabled=$DISABLED target=$TARGET effect=$BACKEND peak=$PEAK dropped=$DROPPED non_finite=$NONFINITE health=${HEALTH:0:200}" >&2
      FAIL=1
    fi
  done
done

# Until #128 hosts external CLAPs, inserting one is refused with a structured error and commits
# nothing (it would otherwise play as passthrough). Remove this case when #128 lands.
unset FLOAT_DISABLED_PLUGIN_BACKENDS
PROJ="$WORK/p-clap-refusal.floatproj"
"$CTL" launch --project "$PROJ" --new-project --no-audio >/dev/null
C="$CTL --project $PROJ"
$C import_media_new_track "{\"path\":\"$SRC\",\"start_sample\":0,\"job_id\":\"j\"}" >/dev/null
$C wait_revision '{"min_revision":1,"timeout_ms":15000}' >/dev/null
TRACK=$($C state | track_of_kind content)
REVISION_BEFORE=$($C state | python3 -c 'import json, sys; print(json.load(sys.stdin)["revision"])')
INSTANCE=$( (uuidgen 2>/dev/null || cat /proc/sys/kernel/random/uuid) | tr 'A-Z' 'a-z')
if REFUSAL=$($C apply_batch "{\"batch\":{\"label\":\"probe\",\"commands\":[{\"kind\":\"insert_effect\",\"payload\":{\"track\":\"$TRACK\",\"instance\":\"$INSTANCE\",\"plugin_id\":\"clap:org.floatdaw.degrade-probe\",\"at\":0}}]}}" 2>&1); then
  echo "FAIL clap insertion refusal: an unhosted external CLAP was accepted" >&2
  FAIL=1
elif ! printf '%s' "$REFUSAL" | grep -q "cannot be inserted yet"; then
  echo "FAIL clap insertion refusal: unexpected error: ${REFUSAL:0:200}" >&2
  FAIL=1
elif [ "$($C state | python3 -c 'import json, sys; print(json.load(sys.stdin)["revision"])')" != "$REVISION_BEFORE" ]; then
  echo "FAIL clap insertion refusal: the refused batch changed the project revision" >&2
  FAIL=1
else
  echo "PASS clap insertion refused with a structured error, project revision unchanged ($REVISION_BEFORE)"
fi
$C shutdown >/dev/null

[ "$FAIL" = 0 ] && echo "plugin degrade matrix: all combinations passed"
exit $FAIL
