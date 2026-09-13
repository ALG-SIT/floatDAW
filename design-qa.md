# Song Map implementation QA — 2026-09-13

final result: passed

## Comparison target and evidence

The selected third concept, **Song Map**, is the visual direction. This is a production adaptation of the existing DAW, not a pixel-identical static reproduction.

- Source visual truth: `/Users/maluyuu/.codex/generated_images/01a0994d-67d8-75a0-8bec-8e6ec1de9f3e/exec-9c24a7dd-7596-43f3-a782-a20fc859d682.png`.
- Rendered implementation: `artifacts/song-map/real-desktop.png`, real React/WebGL UI connected to the isolated headless backend through `floatui` at `http://127.0.0.1:58324`.
- Full comparison: `artifacts/song-map/comparison.png` (source left, implementation right). Both images were opened together and the combined image was inspected.
- Focused comparisons: `comparison-toolbar.png` and `comparison-detail.png` in the same directory, source above implementation, at native pixel density. These inspect labels, control spacing, typography, and waveform/fade surfaces.
- Additional captures: `real-assist.png`, `real-export.png`, `real-compact.png`; deterministic MIDI fixture captures `desktop.png`, `compact.png`.
- Source: 1487 × 1058 pixels. Implementation: 1488 × 1058 CSS/pixel viewport, deviceScaleFactor 1. No scaling was applied; the one-pixel width difference is immaterial. Compact viewport: 760 × 740, density 1, reduced motion.
- State: light theme, six tracks, Chorus range visible, Vocal audio clip selected, lower clip editor open. Source has a fictional Coastline production with split audio/MIDI; implementation contains six 100-second deterministic audio signals, actual Intro/Verse/Chorus/Outro markers, 96 BPM. Wave shapes and section lengths therefore are not pixel-comparable. No production artwork or waveform bitmap substitutes are used.

## Findings and comparison history

| Pass | Finding | Fix and verification |
| --- | --- | --- |
| 1 | P1: old 960px body minimum hid controls at 760px | Removed fixed body minimum, stacked section navigation, wrapped toolbar. Compact screenshots and Playwright document width assertion pass. |
| 1 | P1: piano editor collapsed to a 3px note workspace in a short window | The piano tab allocates the lower workspace while retaining song overview; timeline gets a compact strip. Existing regression test now passes. |
| 1 | P2: track header controls and WebGL lanes had different heights; generic button minimum enlarged the meter | Unified 80px lanes plus shared expanded lane offsets; meter has an explicit 3px footprint. All six visible tracks align in final desktop capture. |
| 2 | P2: a clip beginning before the visible section lost its title offscreen | Clamp the display-only region's left edge and visible width. Final capture shows all six labels when viewing Chorus. Audio position and hit testing remain on the actual timeline model. |
| 2 | P2: old dark/purple tabs and cyan action remained in Assist | Applied warm opaque surface and terracotta action tokens. `real-assist.png` confirms readable tabs and consistent action emphasis. |
| 2 | P2: overview labels could drift from the time-proportional selection strip | Use real duration percentages and leading gaps. Co-located markers share an overview interval; every marker remains available in the section navigator. Final overview boundary matches the Chorus selection. |
| 3 | No outstanding actionable P0/P1/P2 findings in the verified desktop scope | Recaptured the real backend flow after fixes and inspected full and focused comparison images. All 14 UI tests pass. |

## Required fidelity surfaces

- **Fonts/typography:** native system sans (`-apple-system`, BlinkMacSystemFont, Segoe UI fallback), restrained 550–650 weights, 14px base; 12–13px dense track labels remain readable at native capture. Reference typography is somewhat larger, with fewer controls. The production UI preserves input routing and all editing modes. Project titles truncate with a full-title tooltip; long section names remain in the editable field after refusal.
- **Spacing/layout rhythm:** same transport → song overview → sections/arrangement → selection editor hierarchy. Warm empty margins separate work surfaces. Library and Assist are temporary elevated overlays, so opening them does not resize the arrangement. The reference's 3D waveform fade handles are intentionally replaced with existing keyboard-editable fade inputs; the lower area also retains Mixer, Device Chain and Piano Roll access. Compact lower editors scroll internally.
- **Colors/tokens:** pearl `#f4f2ee`, near-white `#fbfaf8`, muted terracotta/sage/sand/blue/lilac tracks. Strong outlines and pressed/current states supplement color. Opaque working surfaces preserve waveform contrast; elevation is concentrated on temporary panels. Focus ring is blue and remains visible on the light surface.
- **Image quality/assets:** real WebGL peaks and MIDI notes, plus a read-only source-content preview. The overview shows actual clip extents rather than a fictional master waveform. Lucide is the existing icon family; no custom drawings replace image assets. Native window controls are supplied by the native window, not imitated in the browser capture. No photographic or illustrative assets are required by this functional DAW layout.
- **Copy/content:** no always-visible AI instruction/slogan. Actual project name, markers and selection lead the page. Assist remains an optional editing aid. New labels exist in Japanese, English, Korean and German. Empty projects explain how to add sections instead of showing fabricated song structure.

## Interaction and accessibility evidence

- Real backend: section navigation does not change revision; clip selection, mute/Undo, add section/Undo, play/stop, save and WAV export pass. Final session: six tracks, revision 26, saved, zero browser page/console errors.
- Deterministic browser tests: delayed request, rejection, retry, double submit, retained input, empty project, import cancellation, recording feedback, drawer focus return, no layout shift, and reduced motion pass.
- Native buttons/selects/range inputs retain keyboard behavior and accessible names. Active states use `aria-pressed` or `aria-current`; Assist closes on Escape and restores opener focus. Section form cancellation restores its add button focus.
- Source waveform preview is read-only; it does not claim to visualize final DSP, fades or stretched output. Initial large-media peak loading can take several seconds; its status occupies a fixed slot and does not block transport.

## Scope and follow-up

This result covers Chromium rendering with the real headless backend and deterministic failure fixtures. Native WKWebView, physical audio/MIDI devices, screen reader sessions, OS text scaling, touch/mobile use and live AI providers were not validated here. No WCAG certification or hardware playback claim is made. A future refinement can provide directly manipulated fade handles and a mixed master overview if those have real data and command semantics; they are not simulated in this implementation.

Implementation checklist: layout, shared time projection, command-backed section edits, failure handling, keyboard focus, real backend round trips, unit/UI checks and final visual recapture are complete. Repository CI status is recorded separately in the implementation report and PR.

## Follow-up: full theme and rotary-control audit

The initial three passes above were scoped to the Song Map main flow. The subsequent
user review identified genuine omissions in settings and secondary surfaces. The
follow-up expands coverage to every settings tab, export, context tabs, menus,
library, shortcuts, effect/synth controls, mixer and spectrum canvas.

P1/P2 findings fixed: stale dark/cyan colors, clipped device controls, hidden mixer
labels, completed gain drafts masking Undo, a shortcuts dialog resizing the timeline,
and an effect catalogue covered by the timeline/deck tabs. Shared theme tokens now
also drive canvas colors. The parameter grid uses labeled dials plus numeric readouts;
track rows remain aligned at 80px. The synth capture shows all nine readouts, and the
settings capture confirms all controls and actions on the shared opaque surface.

Evidence is in `artifacts/theme-controls/`: real desktop/settings/compact captures,
fixture captures for each secondary surface, and `real-verification.json`. The five
fidelity surfaces above still apply; typography and source media remain unchanged,
spacing now allocates actual control height, palette migration covers secondary UI,
and copy exposes actual units with direct numeric entry. The selected Song Map source
remains the reference for the main workspace; settings have no separate source mockup.

The detailed cause/change/verification record is
`docs/reports/2026-09-13-theme-and-knob-audit.md`. This follow-up uses Chromium and the
real headless backend, with deterministic fixtures for refusals. Native/hardware and
live-provider limitations above still apply.

Final source/implementation comparison: `artifacts/theme-controls/comparison.png`
(source left, real implementation right, native pixels). Inspected together; source
1487×1058 and implementation1488×1058. Actual media and controls explain the documented
content differences; the shared warm palette and floating work surfaces remain intact.
