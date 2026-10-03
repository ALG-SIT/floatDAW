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


## Follow-up: library, inspector, resizing and transport

### Findings and adopted structure

- The mixer used `height: max-content` and start alignment alongside fractional
  grid rows. Explicit cross-axis sizing makes faders/meters consume the resized
  dock, while the minimum strip size preserves scrolling in very short docks.
- Browser tabs were inert and also hidden by old CSS. They now select Add, Project
  and Loops, with keyboard navigation. The instrument picker is portaled and does
  not displace the sidebar. A rendered test detected that a component CSS import
  was evaluated before global styles; the entry point now owns the override order,
  and the search field has one border/focus treatment.
- The source library and selection inspector retain distinct responsibilities.
  Removing either would hide useful source/selection actions; combining both would
  compete for the same pane. Removed inactive Favorites/Recent shortcuts, duplicate
  import footer, and inspector Basic/Detail explanatory tabs. Actual preview files
  remain in Project. Loop-folder selection remains available after folders exist.
- Inspector track gain/pan and clip gain are directly editable using existing batch
  commands. Refusal restores authoritative values and stale failures cannot update
  a different selection. Undo/effect-state changes refresh sound-character controls,
  which are now an optional disclosure. Full device/clip editing remains in the dock.
- Loop was hidden inside recording options. Loop and Return to start are now direct
  transport buttons, with L/0 shortcuts and backend acknowledgement. A loop without
  a range reports how to set it; the UI does not invent a range. Seek is unavailable
  while recording or capturing plug-in state.
- Additional confirmed defects: command palette lacked keyboard candidate selection;
  export lacked focus containment/restoration; track menus could not dismiss and
  Escape during track renaming could commit the typed name. These are fixed. Tempo
  also commits on blur, validates 20–400 BPM and restores a refused edit. All new
  text is translated across the 16 supported locale dictionaries.

Gemini 3.8 Flash (`agy --model gemini-3.8-flash-high`) independently audited the source
and implemented the scoped TrackHeader fixes. Two GPT6Luna Workers handled browser /
inspector and template / palette work. Per the user’s correction, all changes were
integrated on the existing `codex/ux-workspace-refinement` branch and PR #21. Workers
were assigned separate files/regions; only the coordinator commits and pushes.

### Verification

- `npm ci`, `npm run build`: passed. Existing Vite dynamic-import/chunk-size warnings
  remain; dependency audit warnings were not addressed by changing the lockfile.
- `npm test`: 55 Vitest files, 560 tests plus 9 sidecar tests passed.
- `FLOAT_UI_TEST_PORT=1442 npx playwright test --reporter=line`: 62 Chromium tests
  passed. Follow-up tests cover dock growth, loop/seek contract, working browser
  categories and stable menu geometry, one search frame, dialogs at 620×440,
  recording-options dismissal, tempo commit, palette keyboard execution, and rename
  cancellation. Standard workspace checks include 960×720 and 1280×720.
- `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`:
  passed. `PATH="$PWD/training_venv/bin:$PATH" cargo test --workspace`: 992 passed,
  13 ignored because their device/performance prerequisites were not enabled.
- `scripts/ui_layout_check.sh --work /Volumes/FastSSD02/dev/floatAIDAW/tmp/ux-followup/real-layout-absolute --keep`:
  passed with 0 violations, using the real headless backend and React UI.
- `scripts/agent_accept.sh --work /Volumes/FastSSD02/dev/floatAIDAW/tmp/ux-followup/agent-accept --keep`:
  passed; peak 0.5, 49,152 captured frames, 0 discontinuities. This is functional
  verification under null audio, not physical-device RT performance acceptance.
- Real backend follow-up: `floatctl launch --project P --new-project --no-audio
  --http-port 0`, `add-track`, `apply_batch(set_loop_region)`, `seek 48000`, then
  `floatui --project P --port 1445 open` and UI clicks on Loop / Return to start plus
  one inspector gain keyboard step. `floatctl state` confirmed revision 4,
  loop_enabled=true, position_sample=0, gain_db=-0.5. UI and backend agree.
  The local reproduction script is `tmp/ux-followup/live-verification.py` and its
  measurement is `tmp/ux-followup/live-result.json`; generated files are not committed.
- Screenshots: `tmp/ux-followup/mixer-compact.png`, `mixer-expanded.png`, `browser.png`,
  `template-short.png`, `real-inspector.png`, `real-browser.png`. Browser test traces
  and JSON resize measurements are generated under `apps/desktop/test-results/`.
- No changes to Rust, backend IPC, project schema, engine graph or RT code. Native
  WKWebView/Windows rendering, real audio/MIDI devices and vendor editor windows
  remain unverified; browser and synthetic-input success does not establish them.

GitHub Actions for the final pushed head must be checked separately from these local
results. Prior runs of PR #21 do not verify this follow-up.
