#!/usr/bin/env bash
# Browser layout gate: asserts that no UI panel paints outside its own box.
#
# jsdom (bun run test) has no layout engine, so a CSS overflow cannot be caught there.
# Phase 0084 fixed the track header's vertical overflow and phase 0085 still shipped a
# horizontal one: `repeat(6, max-content)` sized the control row's tracks to 196.3px
# inside a 183px box, so the record-arm button and the input select painted over the
# region layer. Phase 0087 checks rack-device effect cards in the device chain as well
# (now the inspector's Inserts tab).
# This script measures the real thing in Chromium via `floatui eval`.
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
# The browser helper runs from apps/desktop, so preserve the caller's work path.
WORK_DIR=$(cd "$WORK_DIR" && pwd)

PROJECT="$WORK_DIR/project"
CONFIG="$WORK_DIR/config"
DISCOVERY="$PROJECT/.floatdaw/automation.json"
FLOATCTL="$BIN_DIR/floatctl"
DESKTOP_DIR="$ROOT_DIR/apps/desktop"
LAUNCHED=0
OPENED=0

fail() { echo "ui_layout_check.sh: $*" >&2; exit 1; }
floatui() { (cd "$DESKTOP_DIR" && bun run floatui --project "$PROJECT" "$@"); }
cleanup() {
  ((OPENED)) && floatui close >/dev/null 2>&1 || true
  if ((LAUNCHED)); then
    PID=""
    if [[ -f "$DISCOVERY" ]]; then
      PID=$(sed -n 's/.*"pid"[[:space:]]*:[[:space:]]*\([0-9][0-9]*\).*/\1/p' "$DISCOVERY" 2>/dev/null | head -n 1 || true)
    fi
    FLOAT_CONFIG_DIR="$CONFIG" "$FLOATCTL" --project "$PROJECT" shutdown >/dev/null 2>&1 || true
    for _ in {1..50}; do
      [[ ! -f "$DISCOVERY" ]] && { [[ -z "${PID:-}" ]] || ! kill -0 "$PID" 2>/dev/null; } && break
      sleep 0.1
    done
    if [[ -n "${PID:-}" ]] && kill -0 "$PID" 2>/dev/null; then
      echo "ui_layout_check.sh: graceful shutdown timed out; terminating pid $PID" >&2
      kill "$PID" 2>/dev/null || true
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
# Music projects expose an explicit Master track at tracks[0]; the Mixer sorts it last.
# Resolve the added content track by name from parsed JSON so the effects land on the
# same track the UI selects below, not on the Master bus.
TRACK=$(FLOAT_CONFIG_DIR="$CONFIG" "$FLOATCTL" --project "$PROJECT" state | python3 -c '
import json, sys
tracks = json.load(sys.stdin).get("tracks", [])
ids = [t["track_id"] for t in tracks if t.get("kind") != "master" and t.get("name") == "Layout track"]
print(ids[0] if ids else "")
')
[[ -n "$TRACK" ]] || fail "could not read the Layout track id back"
FLOAT_CONFIG_DIR="$CONFIG" "$FLOATCTL" --project "$PROJECT" apply_batch \
  "{\"batch\":{\"label\":\"layout\",\"commands\":[{\"kind\":\"set_track_param\",\"payload\":{\"track\":\"$TRACK\",\"value\":{\"type\":\"volume\",\"value\":-12.3}}}]}}" >/dev/null

floatui open >/dev/null
OPENED=1

# Startup scanning may still be active after the headless transport becomes ready.
# Exercise the real progress view, including its explicit degraded continuation.
floatui --timeout 60000 eval '(async () => {
  const deadline = Date.now() + 45000;
  while (!document.querySelector(".app-shell")) {
    const continueButton = document.querySelector("[data-testid=plugin-scan-startup] button");
    if (continueButton instanceof HTMLButtonElement && !continueButton.disabled) continueButton.click();
    if (Date.now() >= deadline) throw new Error("Startup did not reveal the editor before the layout gate deadline");
    await new Promise(resolve => setTimeout(resolve, 100));
  }
})()' >/dev/null

# Expanded automation must align with the timeline and keep its picker inside
# the track header. The two independently laid-out surfaces must not drift.
floatui eval '(async () => {
  const header = document.querySelector(".track-header");
  const toggle = header?.querySelector("button[data-testid=\"automation-toggle\"]");
  if (!toggle) throw new Error("automation toggle not found");
  toggle.click();
  await new Promise(resolve => setTimeout(resolve, 100));
  const trigger = header.querySelector(".automation-picker-trigger");
  if (!trigger) throw new Error("automation picker not found");
  trigger.click();
  await new Promise(resolve => setTimeout(resolve, 100));
  const select = document.querySelector(".automation-target-picker select");
  if (!select || !select.querySelector("option[value=\"native:fader\"]")) throw new Error("fader target not found");
  select.value = "native:fader";
  select.dispatchEvent(new Event("change", { bubbles: true }));
  const deadline = Date.now() + 5000;
  while (!header.querySelector(".automation-lane-header") || !document.querySelector(".automation-lane")) {
    if (Date.now() > deadline) throw new Error("automation lane not created");
    await new Promise(resolve => setTimeout(resolve, 50));
  }
  const h = header.getBoundingClientRect();
  const p = trigger.getBoundingClientRect();
  const a = header.querySelector(".automation-lane-header").getBoundingClientRect();
  const lane = document.querySelector(".automation-lane").getBoundingClientRect();
  if (p.bottom > h.bottom + 0.5 || Math.abs(a.top - lane.top) > 0.5 || Math.abs(a.height - lane.height) > 0.5)
    throw new Error(`automation geometry: picker overhang ${p.bottom - h.bottom}, lane offset ${a.top - lane.top}`);
})()' >/dev/null
floatui screenshot "$WORK_DIR/layout-automation.png" >/dev/null
# A genuine browser click must reach the SVG rather than being captured by the
# timeline's rubber-band gesture; verify the new point in the projected UI.
floatui click '.automation-lane svg' >/dev/null
floatui eval '(async () => {
  const deadline = Date.now() + 5000;
  while (document.querySelectorAll(".automation-lane circle").length < 2) {
    if (Date.now() > deadline) throw new Error("automation background click did not create a point");
    await new Promise(resolve => setTimeout(resolve, 50));
  }
})()' >/dev/null
floatui eval 'document.querySelector(".track-header button[data-testid=\"automation-toggle\"]").click()' >/dev/null

# 1. Open Mixer explicitly: the current initial dock is Clip, not Mixer.
floatui eval '(async () => {
  const tabs = Array.from(document.querySelectorAll(".deck-tabs button[role=\"tab\"]"));
  const mixerTab = tabs.find(b => b.textContent && (b.textContent.toLowerCase().includes("mixer") || b.textContent.includes("ミキサー"))) || tabs[0];
  if (!mixerTab) throw new Error("Mixer tab not found");
  mixerTab.click();
  const deadline = Date.now() + 5000;
  while (!document.querySelector(".channel-strip")) {
    if (Date.now() >= deadline) throw new Error("Mixer did not reveal a channel strip");
    await new Promise(resolve => setTimeout(resolve, 20));
  }
})()' >/dev/null

# Inspect Mixer view (track-header, channel-strip, ci-panel)
REPORT_MIXER=$(floatui eval '(() => {
  const requiredPanels = ["track-header", "channel-strip", "ci-panel"];
  const bad = [];
  for (const cls of requiredPanels) {
    const els = document.querySelectorAll("." + cls);
    if (els.length === 0) {
      bad.push({ panel: cls, why: "panel not found (0 elements)" });
    }
  }

  const panels = ["track-header", "channel-strip", "ci-panel"];
  for (const cls of panels) {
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
  return { view: "mixer", violations: bad.slice(0, 12), count: bad.length };
})()')

echo "Mixer check: $REPORT_MIXER"
floatui screenshot "$WORK_DIR/layout-mixer.png" >/dev/null

# 2. Select track programmatically (clicking center of track-header would hit solo button)
floatui eval '(async () => {
  const strip = Array.from(document.querySelectorAll(".channel-strip:not(.master-strip)"))
    .find(el => el.textContent && el.textContent.includes("Layout track"));
  if (!strip) throw new Error("Layout track channel strip not found");
  strip.click();
  const deadline = Date.now() + 5000;
  while (strip.getAttribute("aria-current") !== "true") {
    if (Date.now() >= deadline) throw new Error("Layout track strip did not become the selected track");
    await new Promise(resolve => setTimeout(resolve, 20));
  }
})()' >/dev/null

# 3. Insert eq and reverb into selected track
FLOAT_CONFIG_DIR="$CONFIG" "$FLOATCTL" --project "$PROJECT" apply_batch \
  "{\"batch\":{\"label\":\"insert eq\",\"commands\":[{\"kind\":\"insert_effect\",\"payload\":{\"track\":\"$TRACK\",\"instance\":\"11111111-1111-1111-1111-111111111111\",\"plugin_id\":\"builtin:float.eq\",\"at\":0}}]}}" >/dev/null
FLOAT_CONFIG_DIR="$CONFIG" "$FLOATCTL" --project "$PROJECT" apply_batch \
  "{\"batch\":{\"label\":\"insert reverb\",\"commands\":[{\"kind\":\"insert_effect\",\"payload\":{\"track\":\"$TRACK\",\"instance\":\"22222222-2222-2222-2222-222222222222\",\"plugin_id\":\"builtin:float.reverb\",\"at\":1}}]}}" >/dev/null
# The drum kit renders a pad grid rather than a slider column, so it is the one
# card whose contents are laid out by the device itself: check it here too.
FLOAT_CONFIG_DIR="$CONFIG" "$FLOATCTL" --project "$PROJECT" apply_batch \
  "{\"batch\":{\"label\":\"insert drums\",\"commands\":[{\"kind\":\"insert_effect\",\"payload\":{\"track\":\"$TRACK\",\"instance\":\"33333333-3333-3333-3333-333333333333\",\"plugin_id\":\"builtin:float.drums\",\"at\":2}}]}}" >/dev/null

# 4. Open the device chain, which lives in the inspector's Inserts tab
floatui eval '(async () => {
  const tab = document.querySelector(".ci-tabs [role=\"tab\"][id$=\"-inserts\"]");
  if (!tab) throw new Error("Inspector Inserts tab not found");
  tab.click();
  const deadline = Date.now() + 5000;
  while (document.querySelectorAll(".rack-device").length < 3) {
    if (Date.now() >= deadline) {
      const cards = Array.from(document.querySelectorAll(".rack-device"), el => el.getAttribute("aria-label"));
      throw new Error("Inserts tab did not show the inserted devices: " + JSON.stringify(cards));
    }
    await new Promise(resolve => setTimeout(resolve, 20));
  }
})()' >/dev/null

# 5. Measure rack-device layout in Device Chain
# - Strictly asserts no horizontal overflow (width 190 containment)
# - Validates intentional vertical scrolling without arbitrary hidden truncation
# - Proves all effect parameter sliders are accessible and fit inside visible clip when scrolled
REPORT_DEVICE=$(floatui eval '(() => {
  const rackDevices = document.querySelectorAll(".rack-device");
  const bad = [];
  if (rackDevices.length === 0) {
    bad.push({ panel: "rack-device", why: "expected rack-device elements for inserted effects, found 0" });
  }

  const sliderAudit = [];

  for (const box of rackDevices) {
    const b = box.getBoundingClientRect();
    const style = getComputedStyle(box);
    const isScrollableY = style.overflowY === "auto" || style.overflowY === "scroll";

    // 1. Strict horizontal containment
    if (box.scrollWidth > box.clientWidth) {
      bad.push({
        panel: "rack-device",
        why: "scrollWidth " + box.scrollWidth + " > clientWidth " + box.clientWidth + " (horizontal overflow)",
      });
    }

    // 2. Vertical overflow without scroll container is forbidden
    if (box.scrollHeight > box.clientHeight && !isScrollableY) {
      bad.push({
        panel: "rack-device",
        why: "scrollHeight " + box.scrollHeight + " > clientHeight " + box.clientHeight + " without scrollable overflow-y",
      });
    }

    // 3. For every child element, check horizontal bounds at initial scroll
    for (const el of box.querySelectorAll("*")) {
      if (getComputedStyle(el).position === "absolute") continue;
      const r = el.getBoundingClientRect();
      if (r.width === 0 && r.height === 0) continue;
      const horizontalOver = r.right - b.right;
      if (horizontalOver > 0.5) {
        bad.push({
          panel: "rack-device",
          el: (el.className || el.tagName).toString().slice(0, 32),
          horizontalOver: +horizontalOver.toFixed(1),
        });
      }
      if (!isScrollableY) {
        const verticalOver = r.bottom - b.bottom;
        if (verticalOver > 0.5) {
          bad.push({
            panel: "rack-device",
            el: (el.className || el.tagName).toString().slice(0, 32),
            verticalOver: +verticalOver.toFixed(1),
          });
        }
      }
    }

    // 4. Verify accessibility of ALL sliders: prove that every parameter can be scrolled into view and operated
    const sliders = box.querySelectorAll("input[type=\"range\"]");
    const deviceTitle = box.querySelector("strong")?.textContent || "device";
    let accessibleSliders = 0;

    for (const slider of sliders) {
      slider.scrollIntoView({ block: "nearest" });
      const sr = slider.getBoundingClientRect();
      const fitsHorizontally = sr.left >= b.left - 1.0 && sr.right <= b.right + 1.0;
      const fitsVertically = sr.top >= b.top - 1.0 && sr.bottom <= b.bottom + 1.0;
      if (fitsHorizontally && fitsVertically) {
        accessibleSliders++;
      } else {
        bad.push({
          panel: "rack-device",
          device: deviceTitle,
          why: "slider cannot be fully scrolled into visible clip",
          fitsHorizontally,
          fitsVertically,
        });
      }
    }

    sliderAudit.push({
      device: deviceTitle,
      totalSliders: sliders.length,
      accessibleSliders,
      isScrollableY,
      scrollInfo: { clientHeight: box.clientHeight, scrollHeight: box.scrollHeight },
    });

    // Reset scroll position to top
    box.scrollTop = 0;
  }

  return {
    view: "device-chain",
    rackCount: rackDevices.length,
    sliderAudit,
    violations: bad.slice(0, 12),
    count: bad.length,
  };
})()')

echo "Device chain check: $REPORT_DEVICE"
floatui screenshot "$WORK_DIR/layout-device.png" >/dev/null
floatui screenshot "$WORK_DIR/layout.png" >/dev/null

# Scroll to bottom and take another screenshot to prove end sliders are accessible
floatui eval '(() => {
  for (const box of document.querySelectorAll(".rack-device")) {
    box.scrollTop = box.scrollHeight - box.clientHeight;
  }
})()' >/dev/null
sleep 0.1
floatui screenshot "$WORK_DIR/layout-device-scrolled.png" >/dev/null

# Reset scroll back to top
floatui eval '(() => {
  for (const box of document.querySelectorAll(".rack-device")) {
    box.scrollTop = 0;
  }
})()' >/dev/null

COUNT_MIXER=$(sed -n 's/.*"count"[[:space:]]*:[[:space:]]*\([0-9][0-9]*\).*/\1/p' <<<"$REPORT_MIXER" | head -n 1)
[[ -n "$COUNT_MIXER" ]] || fail "mixer layout probe returned no count: $REPORT_MIXER"
[[ "$COUNT_MIXER" == 0 ]] || fail "$COUNT_MIXER element(s) paint outside their panel in mixer view"

COUNT_DEVICE=$(sed -n 's/.*"count"[[:space:]]*:[[:space:]]*\([0-9][0-9]*\).*/\1/p' <<<"$REPORT_DEVICE" | head -n 1)
[[ -n "$COUNT_DEVICE" ]] || fail "device layout probe returned no count: $REPORT_DEVICE"
[[ "$COUNT_DEVICE" == 0 ]] || fail "$COUNT_DEVICE element(s) paint outside their panel in device chain view"

SNAPSHOT=$(floatui snapshot)
ERRORS=$(sed -n 's/.*"errors"[[:space:]]*:[[:space:]]*\[\([^]]*\)\].*/\1/p' <<<"$SNAPSHOT" | head -n 1)
[[ -z "${ERRORS// /}" ]] || fail "snapshot reported UI errors: $ERRORS"

echo "ui layout check passed: no element paints outside track-header / channel-strip / ci-panel / rack-device"
