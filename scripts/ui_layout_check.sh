#!/usr/bin/env bash
# Browser layout gate: asserts that no UI panel paints outside its own box.
#
# jsdom (npm test) has no layout engine, so a CSS overflow cannot be caught there.
# Phase 0084 fixed the track header's vertical overflow and phase 0085 still shipped a
# horizontal one: `repeat(6, max-content)` sized the control row's tracks to 196.3px
# inside a 183px box, so the record-arm button and the input select painted over the
# region layer. This script measures the real thing in Chromium via `floatui eval`.
set -euo pipefail

ROOT_DIR=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
BIN_DIR="target/debug"
WORK_DIR=""
KEEP=0

while (($#)); do
  case "$1" in
    --bin-dir) BIN_DIR=${2:?--bin-dir requires DIR}; shift 2 ;;
    --work) WORK_DIR=${2:?--work requires DIR}; shift 2 ;;
    --keep) KEEP=1; shift ;;
    *) echo "ui_layout_check.sh: unknown option: $1" >&2; exit 2 ;;
  esac
done

case "$BIN_DIR" in
  /*) ;;
  *) BIN_DIR="$ROOT_DIR/$BIN_DIR" ;;
esac
if [[ -z "$WORK_DIR" ]]; then
  WORK_DIR=$(mktemp -d "${TMPDIR:-/tmp}/float-ui-layout.XXXXXX")
  CREATED_WORK=1
else
  mkdir -p "$WORK_DIR"
  CREATED_WORK=0
fi

PROJECT="$WORK_DIR/project"
CONFIG="$WORK_DIR/config"
DISCOVERY="$PROJECT/.floatdaw/automation.json"
FLOATCTL="$BIN_DIR/floatctl"
DESKTOP_DIR="$ROOT_DIR/apps/desktop"
LAUNCHED=0
OPENED=0

fail() { echo "ui_layout_check.sh: $*" >&2; exit 1; }
floatui() { (cd "$DESKTOP_DIR" && npm run -s floatui -- --project "$PROJECT" "$@"); }
cleanup() {
  ((OPENED)) && floatui close >/dev/null 2>&1 || true
  if ((LAUNCHED)); then
    FLOAT_CONFIG_DIR="$CONFIG" "$FLOATCTL" --project "$PROJECT" shutdown >/dev/null 2>&1 || true
    if [[ -f "$DISCOVERY" ]]; then
      PID=$(sed -n 's/.*"pid"[[:space:]]*:[[:space:]]*\([0-9][0-9]*\).*/\1/p' "$DISCOVERY" | head -n 1)
      [[ -n "${PID:-}" ]] && kill "$PID" 2>/dev/null || true
    fi
  fi
  ((CREATED_WORK)) && ((KEEP == 0)) && rm -rf "$WORK_DIR"
  return 0
}
trap cleanup EXIT INT TERM

[[ -x "$FLOATCTL" ]] || fail "missing $FLOATCTL (build float-desktop first)"

cd "$ROOT_DIR"
mkdir -p "$CONFIG"
FLOAT_CONFIG_DIR="$CONFIG" "$FLOATCTL" launch --project "$PROJECT" --new-project --no-audio --http-port 0 >/dev/null
LAUNCHED=1
for _ in {1..50}; do [[ -f "$DISCOVERY" ]] && break; sleep 0.1; done
[[ -f "$DISCOVERY" ]] || fail "headless runtime did not publish discovery"

# A long gain readout is the widest the knob labels ever get.
FLOAT_CONFIG_DIR="$CONFIG" "$FLOATCTL" --project "$PROJECT" add-track "Layout track" audio >/dev/null
TRACK=$(FLOAT_CONFIG_DIR="$CONFIG" "$FLOATCTL" --project "$PROJECT" state \
  | sed -n 's/.*"track_id"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' | head -n 1)
[[ -n "$TRACK" ]] || fail "could not read the track id back"
FLOAT_CONFIG_DIR="$CONFIG" "$FLOATCTL" --project "$PROJECT" apply_batch \
  "{\"batch\":{\"label\":\"layout\",\"commands\":[{\"kind\":\"set_track_param\",\"payload\":{\"track\":\"$TRACK\",\"value\":{\"type\":\"volume\",\"value\":-12.3}}}]}}" >/dev/null

# Phase 0086: the device chain rack is a fixed 190px column, so its parameter
# controls are the easiest place in the app to paint outside the card.
FLOAT_CONFIG_DIR="$CONFIG" "$FLOATCTL" --project "$PROJECT" apply_batch \
  "{\"batch\":{\"label\":\"layout effects\",\"commands\":[{\"kind\":\"insert_effect\",\"payload\":{\"track\":\"$TRACK\",\"instance\":\"11111111-1111-4111-8111-111111111111\",\"plugin_id\":\"builtin:float.eq\",\"at\":0}},{\"kind\":\"insert_effect\",\"payload\":{\"track\":\"$TRACK\",\"instance\":\"22222222-2222-4222-8222-222222222222\",\"plugin_id\":\"builtin:float.comp\",\"at\":1}}]}}" >/dev/null

floatui open >/dev/null
OPENED=1

# Select the track and bring the Device Chain tab into view before probing it.
DEVICE_TAB=$(floatui eval '(() => {
  const header = document.querySelector(".track-header");
  if (!header) return "no-track-header";
  header.click();
  const tab = Array.from(document.querySelectorAll("button"))
    .find(b => /device chain|デバイス/i.test(b.textContent || ""));
  if (!tab) return "no-device-tab";
  tab.click();
  return "clicked";
})()')
grep -q clicked <<<"$DEVICE_TAB" || fail "could not open the device chain tab: $DEVICE_TAB"

REPORT=$(floatui eval '(() => {
  const panels = ["track-header", "channel-strip", "ci-panel", "rack-device"];
  const bad = [];
  const seen = {};
  for (const cls of panels) {
    seen[cls] = document.querySelectorAll("." + cls).length;
    for (const box of document.querySelectorAll("." + cls)) {
      const b = box.getBoundingClientRect();
      if (box.scrollWidth > box.clientWidth) {
        bad.push({ panel: cls, why: "scrollWidth " + box.scrollWidth + " > clientWidth " + box.clientWidth });
      }
      if (box.scrollHeight > box.clientHeight) {
        bad.push({ panel: cls, why: "scrollHeight " + box.scrollHeight + " > clientHeight " + box.clientHeight });
      }
      for (const el of box.querySelectorAll("*")) {
        if (getComputedStyle(el).position === "absolute") continue;
        const r = el.getBoundingClientRect();
        if (r.width === 0 && r.height === 0) continue;
        const over = Math.max(r.right - b.right, r.bottom - b.bottom);
        if (over > 0.5) {
          bad.push({ panel: cls, el: (el.className || el.tagName).toString().slice(0, 32), overhang: +over.toFixed(1) });
        }
      }
    }
  }
  return { violations: bad.slice(0, 12), count: bad.length, seen };
})()')

echo "$REPORT"
COUNT=$(sed -n 's/.*"count"[[:space:]]*:[[:space:]]*\([0-9][0-9]*\).*/\1/p' <<<"$REPORT" | head -n 1)
[[ -n "$COUNT" ]] || fail "layout probe returned no count: $REPORT"
[[ "$COUNT" == 0 ]] || fail "$COUNT element(s) paint outside their panel (see report above)"

# A probe that matched nothing would pass vacuously.
RACKS=$(sed -n 's/.*"rack-device"[[:space:]]*:[[:space:]]*\([0-9][0-9]*\).*/\1/p' <<<"$REPORT" | head -n 1)
[[ -n "$RACKS" && "$RACKS" != 0 ]] || fail "the device chain rendered no .rack-device cards, so the probe proved nothing"

SNAPSHOT=$(floatui snapshot)
ERRORS=$(sed -n 's/.*"errors"[[:space:]]*:[[:space:]]*\[\([^]]*\)\].*/\1/p' <<<"$SNAPSHOT" | head -n 1)
[[ -z "${ERRORS// /}" ]] || fail "snapshot reported UI errors: $ERRORS"

echo "ui layout check passed: no element paints outside track-header / channel-strip / ci-panel / rack-device"
