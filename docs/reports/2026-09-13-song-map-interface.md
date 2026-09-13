# Song Map interface implementation and verification

## Outcome

The third design direction, Song Map, now drives the production React/WebGL interface. Editing starts from the actual song and selection: an overview of clip extents and marker ranges, a section navigator, the arrangement, and an editor for the selected clip. Library, Assist and Inspector open as temporary panels. The default screen removes the permanent AI intent strip and large technical project path.

The light pearl palette, muted track colors, restrained borders and elevated temporary panels express Float's name without making editing surfaces translucent. The actual timeline renderer, audio peaks, MIDI notes, device chain and project command flows remain functional.

## Behavior and boundaries

- Selecting a section focuses its time range; Whole song fits the arrangement. Navigation is view state and creates no history entry.
- Sections derive from existing markers. A section ends at the next strictly later marker, or project content end. Co-located markers remain independently navigable; the overview uses their shared interval. Leading time before the first marker remains a real gap. Empty projects do not acquire fictional sections.
- Adding a section issues the existing `add_marker` command through `applyBatch`/CommandBus at the current playhead. Pending submission is guarded; refusal preserves the name and leaves the project untouched. Undo works through the existing history.
- Opening and closing Assist leaves timeline geometry and selection intact. Escape/close restores keyboard focus. The selected editor follows clip identity; device-chain selection remains persistent when moving to another track.
- Track gain is a labeled native range input. Pan and detailed device controls remain in the mixer/inspector. Recording options and advanced clip processing use disclosures.
- Real source peaks/MIDI notes appear below a selected clip. Loading and failure messages keep a reserved footprint. This preview does not represent applied fades, DSP or the final exported waveform.
- Existing shared renderer time projections handle tempo and meter changes. No schema, Rust command, permission, RT audio or external-provider behavior changes are introduced.

## Verification completed locally

| Check | Result |
| --- | --- |
| `npm ci` in `apps/desktop` | Passed; no dependency or lockfile change |
| `npm run build` | Passed; existing bundle-size/dynamic-import warnings remain |
| `npm test` | 33 files / 220 tests passed |
| `npm run test:ui` | 14 Chromium tests passed |
| `training_venv/bin/python -m pytest training` | 5 passed |
| `cargo fmt --all -- --check` | Passed |
| `cargo clippy --workspace --all-targets -- -D warnings` | Passed |
| `PATH="$PWD/training_venv/bin:$PATH" cargo test --workspace` | Passed (exit 0; hardware/live ignored tests remain ignored) |
| `git diff --check` | Passed |

New tests cover empty and coincident markers, tempo and meter changes, non-mutating section navigation, compact/reduced-motion layout, drawer focus/geometry, and command refusal with repeated submit. Existing UI regressions were updated to use the new visible entry points, retaining their assertions about waiting, retry, selection targets, recording, importing, and saving/export failures.

## Real backend procedure and evidence

A separate project, `/tmp/float-song-map.floatproj`, and configuration directory were used. No user's musical project was edited. Six deterministic 48kHz, 100-second test signals were imported, with four markers and tempo 96. This is actual media processing, not real microphone input or a musical listening assessment.

1. Run `float-desktop --headless --project /tmp/float-song-map.floatproj --no-audio --automation-http-port 58323` with `FLOAT_CONFIG_DIR=/tmp/float-song-map-config`.
2. `floatctl --project /tmp/float-song-map.floatproj import_media_new_track '{"path":"<test WAV>","start_sample":0,"job_id":"song-map-<track>"}'` for each signal; `apply_batch` sets tempo, names and `add_marker` commands. Wait until `floatctl ... state` reports six tracks.
3. From `apps/desktop`, `npm run floatui -- --project /tmp/float-song-map.floatproj --port 58324 open` connects the real UI to that backend. `snapshot`, `screenshot` and DOM inspection use this same project. No computer-use tools were used.
4. A headless Playwright browser at 1488×1058, density 1, loads that server and operates section navigation, Vocal selection, Assist opening/closing, Vocal mute/Undo, section creation/Undo, play/stop, save, and export. Compare UI state with `floatctl ... state` after each mutation. Repeat at 760×740 with reduced motion. The local replay is `node tmp/song-map-verify.mjs` (requires that isolated seeded session).
5. `float-audio-lab analyze --wav artifacts/song-map/song-map-export.wav --kind full` validates the exported file.

Final real session: **6 tracks, revision 26, no unsaved changes, 0 browser errors**. Revision includes setup and repeated smoke-test Undo cycles; section navigation itself leaves it unchanged. Export: 48kHz stereo, 4,896,000 frames / 102s including the export tail; peak 0.79592896, RMS 0.1395637753, non-finite samples 0, clipping intervals 0, detected discontinuities 0. Hardware xruns/dropped samples were not measured with `--no-audio`.

Local evidence (generated and intentionally not committed):

- `artifacts/song-map/real-desktop.png`, `real-assist.png`, `real-export.png`, `real-compact.png`
- `artifacts/song-map/real-verification.json`, `song-map-export.wav`
- `artifacts/song-map/comparison.png`, `comparison-toolbar.png`, `comparison-detail.png`
- Full comparison and iteration history: [design-qa.md](../../design-qa.md).

## Limits and CI

Native WKWebView, physical audio/MIDI devices, live AI services, screen readers and OS text scaling were not tested in this change. Recorded browser failures use deterministic fixtures; the success flow uses the real backend. No generated screenshots, audio or local state are included in the commit.

Remote CI results are recorded in the pull-request checks. The local results above are not a claim of GitHub Actions success.

## 追加監査

設定などのテーマ適用漏れとツマミ操作の改善は
[2026-09-13-theme-and-knob-audit.md](2026-09-13-theme-and-knob-audit.md) に記録。
本報告の初回検証値と、追加監査の結果は別のチェックポイントとして扱う。
