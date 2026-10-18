import { describe, expect, it } from "vitest";
import appSource from "./App.tsx?raw";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { en } from "./locales/en";
import { ja } from "./locales/ja";

const css = readFileSync(resolve(__dirname, "styles.css"), "utf8");

const keys = [
  "partner.evidenceLabel", "partner.evidenceFact", "partner.evidenceInference", "partner.evidenceAdvice",
  "partner.repairTitle", "partner.repairRetry", "partner.generationStages", "partner.snapshot", "partner.clipWarning",
  "partner.activityPlanning", "partner.activityWorking", "partner.activityReviewing",
  "partner.activityInspectProject", "partner.activityReadNotes", "partner.activityFindSound",
  "partner.activityMeasureMix", "partner.activityWriteMusic", "partner.activityAdjustMix",
  "partner.activityChooseInstrument", "partner.activityAddEffect", "partner.activityAdjustEffect",
  "partner.activityFindTools", "partner.activityReadGuide", "partner.activityReviewFindings",
  "partner.activityPrepareEdit", "partner.activitySavePreference",
];

describe("AI partner panel layout regressions", () => {
  it("has no layout-shifting fullscreen overlay", () => {
    expect(appSource).not.toContain("partnerFullScreen");
    expect(css).not.toContain("partner-fullscreen");
  });

  it("does not use raw colour keywords or hard-coded English in the partner panel", () => {
    expect(appSource).not.toMatch(/"green"|"red"/);
    expect(appSource).not.toContain("Proposed render clips at");
    expect(appSource).not.toContain("Proposal needs repair");
  });

  it("defines new partner strings in en and ja", () => {
    for (const key of keys) {
      expect((en as Record<string, string>)[key], key).toBeTruthy();
      expect((ja as Record<string, string>)[key], key).toBeTruthy();
    }
  });

  it("insets the partner panel so focus rings are not clipped", () => {
    expect(css).toMatch(/\.partner-panel \{[^}]*padding: 3px/s);
  });

  it("keeps the composer outside a single bounded conversation scroller", () => {
    expect(css).toContain(".partner-panel .partner-content-scroll { overflow: hidden; }");
    expect(css).toContain(".partner-panel .chat-messages-list { flex: 1 1 0; min-height: 0; height: auto; overflow-x: hidden; overflow-y: auto; }");
  });

  it("clamps dock width on narrow viewports without overwriting the saved width", () => {
    expect(appSource).toContain("const availableWidth = window.innerWidth - (browserOpen && !isNarrow ? browserWidth + 8 : 0)");
    expect(appSource).toContain("const displayedContextWidth = constrainContextWidth(contextWidth, contextAvailableWidth)");
    expect(appSource).toContain("if (width === displayedContextWidth) return;");
    expect(appSource).toContain("Math.max(200, windowWidth - minCenterWidth - separatorWidth)");
  });

  it("uses the same responsive visibility for the dock, grid column and resizer", () => {
    expect(appSource).toContain("const contextDockVisible = contextOpen && !(browserOpen && isNarrow)");
    expect(appSource).toContain("const columns = `${browserOpen ?");
    expect(appSource).toContain("const showRightResizer = contextDockVisible");
    expect(appSource).toContain("if (open && windowWidth <= 1366) setContextOpen(false)");
  });

  it("keeps non-Partner context tabs independently scrollable", () => {
    const songMapCss = readFileSync(resolve(__dirname, "song-map.css"), "utf8");
    expect(songMapCss).toContain('.song-map-shell > .ai-pane > [role="tabpanel"]:not(.partner-panel)');
    expect(songMapCss).toContain("overflow-y: auto; overscroll-behavior: contain;");
  });

  it("does not submit Enter used to confirm Japanese IME composition", () => {
    expect(appSource).toContain("? imeCompositionEnded(imeEnterStateRef.current)");
    expect(appSource).toContain("imeConfirmationTaskEnded(imeEnterStateRef.current)");
    expect(appSource).toContain("window.setTimeout(() => {");
    expect(appSource).toContain("}, IME_CONFIRM_WINDOW_MS);");
    expect(appSource).not.toContain("queueMicrotask(() => {");
    expect(appSource).toContain("onKeyUp={(event) => { imeEnterStateRef.current = imeEnterKeyUp(imeEnterStateRef.current, event.key); }}");
    expect(appSource).not.toContain("imeCompositionEndedAtRef");
  });

  it("mutes Partner chimes while an independent audio preview is playing", () => {
    expect(appSource).toContain("isPartnerMagicAudioBusy(");
    expect(appSource).toContain("playingPreview !== null");
    expect(appSource).toContain("if (previewRequestRef.current !== request) return;");
  });

  it("keeps live announcements short and excludes elapsed timers and plan changes", () => {
    expect(appSource).toContain('role="status" aria-live="polite" aria-atomic="true">{t("partner.activityIdle")}');
    expect(appSource).toContain('className="partner-live-plan" role="group" aria-labelledby="partner-live-plan-heading"');
    expect(appSource).toContain('<small aria-hidden="true">{t("partner.elapsed"');
    expect(appSource).not.toContain('className="ai-magic-wait" role="status" aria-live="polite"');
  });

  it("clears a previous public summary when a replacement plan has no summary", () => {
    expect(appSource).toContain('if (stage === "partner_plan_updated") {');
    expect(appSource).toContain('setAiProgressSummary(summary ?? "");');
    expect(appSource).toContain("if (summary !== undefined) setAiProgressSummary(summary);");
  });

  it("keeps route internals and generation-stage artifacts out of chat messages", () => {
    expect(appSource).not.toContain("partner.routeDetails");
    expect(appSource).not.toContain("partner.generationStages");
  });
});
