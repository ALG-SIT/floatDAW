# Workspace UX refinement — 2026-10-03

## Problem and behavior

The arrangement and lower editor competed for vertical space, device pickers changed
rack geometry, and ordinary vertical wheel input over regions was canceled. The
transport stopped polling meters when stopped, leaving the last reading visible.

- Lower editors start at 280px and retain the user-resized height between tabs.
  The header has an explicit hide/show control and Cmd/Ctrl+J works from editor
  inputs too. Collapsing closes anchored pickers and moves hidden focus to the toggle.
- Device add controls follow the chain. Searchable plugin pickers render outside the
  rack, preserving card dimensions. Escape restores trigger focus; outside pointer,
  focus, anchor scrolling and window resizing dismiss the nonmodal picker. Scrolling
  its own results does not dismiss it.
- The synth exposes its nine knobs together. Ordinary effects use a compact three
  column grid and header; large vendor parameter sets retain search, paging and an
  internal scroll surface. Mixer pan, gain, mute/solo and inserts fit the normal dock;
  sends are a disclosure, and insert count no longer pushes faders out of alignment.
- Ordinary region wheel input reaches the shared vertical arrangement viewport.
  Horizontal/Shift wheel pans and Ctrl/Meta wheel zooms. A native proportional
  horizontal scroll surface replaces the range-slider scrollbar. Arrow, Page,
  Home/End navigation stays inside that control. Scroll thumbs appear during use
  and become transparent 800ms after activity ends.
- Meters continue reading actual output while stopped, including previews and plugin
  tails. Their peak-hold decay runs independently of incoming value changes. This
  clears silence without concealing real stopped output.
- Piano Roll uses a pencil cursor in Draw mode, supports D/V tool selection, and
  previews the length while drawing by drag. Click reuses the last note length.
  Double-click deletes the pointed note; empty double-click in Select mode adds one.
  MIDI editing continues to commit through the existing batch commands and Undo.
  Velocity and CC/Pitch Bend lanes start collapsed and open independently from the
  toolbar. Closing both returns about 96px to the note grid without increasing the
  dock height. Revealing a lane restores horizontal alignment; hiding controllers
  clears hidden event selection and cancels an unfinished controller gesture.
- The top toolbar uses named icon buttons with tooltips instead of repeated text.
  Right-click timeline menus are portaled and constrained to the window, with Escape
  and outside dismissal. Existing localized accessible names remain available.

Gemini 3.8 Flash through `agy` supplied a read-only audit. Three GPT6Luna Workers
worked on isolated MIDI, plugin and scroll branches. Their results were integrated
and a follow-up Worker review identified the hidden-dock picker and focus-leave cases.

## Layout acceptance

Chromium, macOS, 1280×800, default compose layout, selected MIDI clip:

| Surface | Before | After |
| --- | ---: | ---: |
| Lower MIDI dock | 459px | 280px |
| Arrangement section | 96px | 290px |
| Top toolbar | 68px | 53px |

At 1280×720 the MIDI note workspace stays above 100px. At 960×720 the top toolbar
stays below 65px. The regression suite also checks unchanged card bounds when opening
the picker, zero ordinary card overflow, closed-picker focus after dock collapse,
12-track vertical wheel scrolling, transient thumbs, and viewport-constrained menus.

## Verification

Frontend gates use this checkout's npm dependencies and an explicitly isolated Vite
test port. No other worktree's process or build output was used as evidence.

```sh
cd apps/desktop
npm ci
npm test
npm run build
FLOAT_UI_TEST_PORT=1438 npx playwright test --reporter=line
```

Results: 53 Vitest files / 532 tests plus nine sidecar script tests passed; production
build passed; 55 Chromium UI tests passed. New interaction coverage is in
`playwright/workspace-ux.spec.ts`, PianoRoll tests, Timeline interaction tests, picker
tests and the independent meter-decay test.

`cargo fmt --all -- --check` and workspace Clippy with warnings denied passed.
`cargo test --workspace` completed with 992 passed and 13 ignored tests; ignored
device, live-service and performance gates were not counted as verified.

The first Linux `agent-acceptance` run passed all 54 then-current browser tests but
the real-backend layout gate detected geometry from closed mixer sends. Closed
disclosure contents now explicitly leave layout; the gate itself was not relaxed.
`scripts/ui_layout_check.sh --work "$PWD/tmp/ux-review/layout-gate" --keep` passed
with zero containment violations, and all EQ/Reverb/Drums sliders remained reachable.

Real backend verification used a fresh build from this checkout:

```sh
cargo build -p float-desktop -p float-tools -p float-plugin-sandbox -p float-plugin --bins
FLOAT_CONFIG_DIR="$PWD/tmp/ux-review/config" target/debug/float-desktop \
  --headless --project "$PWD/tmp/ux-review/project" --no-audio --automation-http-port 0
target/debug/floatctl --project tmp/ux-review/project script tmp/ux-review/seed.jsonl
cd apps/desktop
npm run floatui -- --project ../../tmp/ux-review/project --port 1437 open
npm run floatui -- --project ../../tmp/ux-review/project --port 1437 snapshot
```

The test project has 12 tracks, one 16-bar MIDI clip with 16 notes, Float Synth and
Chorus. Backend revision and painted UI revision both reached 4. Both ordinary rack
cards had matching client/scroll heights. UI Draw input added one note via CommandBus
(revision 5, 17 notes), and keyboard Undo restored 16 notes (revision 6).

```sh
target/debug/floatctl --project tmp/ux-review/project transport_control '{"action":{"action":"play"}}'
target/debug/floatctl --project tmp/ux-review/project capture tmp/ux-review/real-output.wav --seconds 2
target/debug/floatctl --project tmp/ux-review/project query_track_meters '{}'
target/debug/floatctl --project tmp/ux-review/project transport_control '{"action":{"action":"stop"}}'
target/debug/float-audio-lab analyze --wav tmp/ux-review/real-output.wav \
  --report-json tmp/ux-review/real-analysis.json
```

Capture: 48kHz stereo, 96,256 frames, dropped samples 0, peak 0.244044,
RMS 0.067149, non-finite samples 0. Live piano meters read L 0.201578 / R 0.215860;
after stop all 24 track meter bars and 12 hold markers returned to 0%. This null-backend
debug run had scheduling xrun notices and is functional evidence, not an audio-device
or real-time performance acceptance result.

Local screenshots and machine logs remain generated artifacts, not committed files:

- `tmp/ux-review/real-midi.png` and `real-devices.png`: React with real backend.
- `tmp/ux-review/after-midi.png`, `after-devices.png`, `after-mixer.png`, `after-scroll.png`:
  reproducible browser layout cases.
- `tmp/ux-review/after-midi-collapsed.png`: expression lanes closed by default.
- `tmp/ux-review/unit-lanes2.log`, `build-lanes2.log`, `browser-lanes2.log`,
  `fmt-final.log`, `clippy-final.log`, `rust-final.log`: gate output.

## Boundaries

No Command/schema, persistence, DSP, RT callback or native menu code changed. Native
macOS/Windows menu migration is separate; this change reduces text through icon controls.
Native WKWebView/Windows visual acceptance, foreign vendor editor windows and real
audio/MIDI devices were not exercised. Arbitrarily large plugin parameter collections
and specialized sampler/drum editors can still require internal scrolling or a larger
user-resized dock; controls remain reachable.
