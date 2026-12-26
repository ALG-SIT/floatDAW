// @vitest-environment jsdom

import React, { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { AnalysisPanel, type AnalysisPanelProps } from "./AnalysisPanel";
import { I18nProvider } from "../i18n";
import { createAnalysisStore } from "../analysisStore";
import type { ProjectAnalysisResult } from "../types";

// @ts-expect-error IS_REACT_ACT_ENVIRONMENT is standard for React 18/19
globalThis.IS_REACT_ACT_ENVIRONMENT = true;

const mockInvoke = vi.fn();
vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => mockInvoke(...args),
}));

function makeResult(overrides: Partial<ProjectAnalysisResult> = {}): ProjectAnalysisResult {
  return {
    revision: 7,
    range: { start_sample: 0, end_sample: 480_000 },
    project_end_sample: 480_000,
    truncated: false,
    fidelity: { status: "full" },
    analysis: {
      sample_rate: 48_000,
      channels: 2,
      frames: 480_000,
      loudness: { integrated_lufs: -9.2, max_short_term_lufs: -7.5, true_peak_dbtp: 0.4 },
      spectrum: {
        bands: { low_db: -12, low_mid_db: -18, mid_db: -22, high_mid_db: -28, high_db: -36 },
        centroid_hz: 1800,
        crest_factor_db: 9.5,
      },
      diagnostics: { silence: [], clipping: [{ start_frame: 96_000, end_frame: 96_010 }] },
    },
    stereo: { correlation: 0.62, width_db: -8.1 },
    ...overrides,
  };
}

const baseProps: AnalysisPanelProps = {
  store: createAnalysisStore(),
  revision: 7,
  loop: { enabled: false, start: 0, end: 0 },
};

let container: HTMLDivElement;
let root: Root;

async function render(props: AnalysisPanelProps = baseProps) {
  await act(async () => {
    root.render(
      <I18nProvider>
        <AnalysisPanel {...props} />
      </I18nProvider>,
    );
  });
}

/** Routes only `analyze_project` to `handler`; other commands (i18n/settings) resolve empty. */
function mockAnalyze(handler: () => Promise<unknown>) {
  mockInvoke.mockImplementation((command: string) =>
    command === "analyze_project" ? handler() : Promise.resolve(undefined),
  );
}

function button(label: string): HTMLButtonElement {
  const found = Array.from(container.querySelectorAll("button")).find((b) => b.textContent === label);
  if (!found) throw new Error(`button not found: ${label}`);
  return found as HTMLButtonElement;
}

async function click(el: HTMLElement) {
  await act(async () => {
    el.click();
  });
}

beforeEach(() => {
  container = document.createElement("div");
  document.body.appendChild(container);
  root = createRoot(container);
  mockInvoke.mockReset();
  baseProps.store = createAnalysisStore();
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
});

describe("AnalysisPanel", () => {
  it("shows an empty prompt before any analysis and does not call the backend", async () => {
    await render();
    expect(container.textContent).toContain("This range has not been analyzed yet");
    const controls = container.querySelector(".analysis-controls");
    expect(controls?.lastElementChild?.textContent).toBe("Analyze");
    expect(controls?.querySelector('[role="group"]')?.getAttribute("aria-label")).toBe("Analysis range");
    expect(mockInvoke).not.toHaveBeenCalledWith("analyze_project", expect.anything());
  });

  it("labels the range controls as a section instead of a second tab strip", async () => {
    await render();
    const heading = container.querySelector(".analysis-range-heading")!;
    expect(heading.tagName).toBe("H3");
    expect(heading.textContent).toBe("Analysis range");
    expect(heading.compareDocumentPosition(container.querySelector(".analysis-scope")!) & Node.DOCUMENT_POSITION_FOLLOWING).not.toBe(0);
  });

  it("analyzes the whole project and renders loudness, targets, spectrum, stereo and clipping", async () => {
    mockAnalyze(() => Promise.resolve(makeResult()));
    await render();
    await click(button("Analyze"));
    expect(mockInvoke).toHaveBeenCalledWith("analyze_project", { range: null });
    expect(container.querySelector(".analysis-hero")?.textContent).toContain("−9.2LUFS (whole song average)");
    expect(container.querySelector(".analysis-hero")?.textContent).toContain("−14");
    expect(container.querySelector(".analysis-hero")?.textContent).toContain("+4.8 dB");
    expect(container.querySelector(".analysis-result-meta")?.textContent).toContain("0:00–0:10");
    expect(container.querySelectorAll('.analysis-charts [role="meter"]')).toHaveLength(6);
    expect(container.querySelector('[data-chip="balance"] .analysis-check-value')?.textContent).toBe("Balanced");
    expect(container.querySelector('[data-chip="stereo"] .analysis-check-value')?.textContent).toBe("Correlation 0.62");
    expect(container.querySelector('[data-chip="clipping"] .analysis-check-value')?.textContent).toBe("1");
    expect(container.querySelector(".analysis-banner.warn")).toBeNull();
  });

  it("opens a check and locates a measured clipping interval", async () => {
    const onLocate = vi.fn();
    mockAnalyze(() => Promise.resolve(makeResult()));
    await render({ ...baseProps, onLocate, sections: [{ id: "a3", name: "A3", start: 48_000, end: 144_000 }] });
    await click(button("Analyze"));
    const row = container.querySelector<HTMLButtonElement>('[data-chip="clipping"] button');
    expect(row?.getAttribute("aria-expanded")).toBe("false");
    if (!row) throw new Error("Missing clipping check");
    await click(row);
    expect(row.getAttribute("aria-expanded")).toBe("true");
    await click(button("Show in timeline: A3 · 0:02"));
    expect(onLocate).toHaveBeenCalledWith(96_000, 96_010);
  });

  it("shows a disabled Section scope when the song has sections but none is selected", async () => {
    await render({ ...baseProps, sections: [{ id: "a3", name: "A3", start: 48_000, end: 144_000 }] });
    expect(button("Section").disabled).toBe(true);
    await render(baseProps);
    expect(container.querySelector(".analysis-scope")?.textContent).not.toContain("Section");
  });

  it("uses the selected section range and does not invent a peak location", async () => {
    const onLocate = vi.fn();
    const fixture = makeResult();
    mockAnalyze(() => Promise.resolve({ ...fixture, analysis: { ...fixture.analysis,
      loudness: { ...fixture.analysis.loudness!, true_peak_dbtp: -0.6 },
      diagnostics: { silence: [], clipping: [] },
    } }));
    await render({ ...baseProps, section: { id: "a3", name: "A3", start: 48_000, end: 144_000 }, onLocate });
    await click(button("Section"));
    await click(button("Analyze"));
    expect(mockInvoke).toHaveBeenCalledWith("analyze_project", { range: { start_sample: 48_000, end_sample: 144_000 } });
    const peak = container.querySelector<HTMLButtonElement>('[data-chip="peak"] button')!;
    await click(peak);
    const details = container.querySelector("#analysis-check-peak");
    expect(peak.getAttribute("aria-expanded")).toBe("true");
    expect(details?.textContent).toContain("−1.0 dBTP");
    expect(details?.querySelector("button, svg")).toBeNull();
    expect(container.querySelector('[data-chip="clipping"] .analysis-check-value')?.textContent).toBe("None");
  });

  it("passes the loop region as the analysis range when selected", async () => {
    mockAnalyze(() => Promise.resolve(makeResult()));
    await render({ ...baseProps, loop: { enabled: true, start: 48_000, end: 96_000 } });
    await click(button("Loop range"));
    await click(button("Analyze"));
    expect(mockInvoke).toHaveBeenCalledWith("analyze_project", {
      range: { start_sample: 48_000, end_sample: 96_000 },
    });
  });

  it("disables the loop scope when no loop region is active", async () => {
    await render();
    expect(button("Loop range").disabled).toBe(true);
  });

  it("shows a loading state while rendering", async () => {
    let resolve!: (value: ProjectAnalysisResult) => void;
    mockAnalyze(() => new Promise<ProjectAnalysisResult>((r) => { resolve = r; }));
    await render();
    await click(button("Analyze"));
    expect(container.querySelector('[role="status"]')?.textContent).toContain("Rendering the mix");
    expect(button("Analyzing…").disabled).toBe(true);
    await act(async () => resolve(makeResult()));
    expect(container.textContent).not.toContain("Rendering the mix");
    expect(button("Analyze")).toBeTruthy();
  });

  it("shows an error and allows retry", async () => {
    mockAnalyze(() => Promise.reject("There is no audio to analyze in the requested range."));
    await render();
    await click(button("Analyze"));
    expect(container.querySelector('[role="alert"]')?.textContent).toContain("There is no audio to analyze");
    mockAnalyze(() => Promise.resolve(makeResult()));
    await click(button("Analyze"));
    expect(container.querySelector('[role="alert"]')).toBeNull();
    expect(container.textContent).toContain("Loudness");
  });

  it("marks the result stale when the project revision changes", async () => {
    mockAnalyze(() => Promise.resolve(makeResult()));
    await render();
    await click(button("Analyze"));
    expect(container.textContent).not.toContain("The project changed after this analysis");
    await render({ ...baseProps, revision: 8 });
    expect(container.querySelector(".analysis-result-meta [role=status]")?.getAttribute("aria-label")).toContain("The project changed after this analysis");
  });

  it("does not invalidate a whole-song measurement for a proven loop-only revision", async () => {
    mockAnalyze(() => Promise.resolve(makeResult()));
    await render({ ...baseProps, history: [] });
    await click(button("Analyze"));
    const change = { target: { type: "project" }, operation: "set", before: { type: "loop_region" }, after: { type: "loop_region" }, quantize_error_samples: null } as const;
    const history = [{ base_snapshot_id: "7", resulting_snapshot_id: "8", diff: { changes: [change], impact: { affected_entities: 1, destructive_effects: 0 } } }];
    await render({ ...baseProps, revision: 8, history });
    expect(container.querySelector(".analysis-result-meta [role=status]")?.textContent).toBe("Playback range only changed");
    await render({ ...baseProps, revision: 9, history });
    expect(container.querySelector(".analysis-result-meta [role=status]")?.textContent).toBe("Changed");
    const gainChange = { ...change, before: { type: "gain", value: -3 }, after: { type: "gain", value: 0 } };
    const mixed = [{ ...history[0], diff: { ...history[0].diff, changes: [change, gainChange] } }];
    await render({ ...baseProps, revision: 8, history: mixed });
    expect(container.querySelector(".analysis-result-meta [role=status]")?.textContent).toBe("Changed");
  });

  it("marks changed loop bounds, even if the loop is then disabled", async () => {
    mockAnalyze(() => Promise.resolve(makeResult()));
    await render({ ...baseProps, loop: { enabled: true, start: 0, end: 480_000 } });
    await click(button("Loop range"));
    await click(button("Analyze"));
    await render({ ...baseProps, loop: { enabled: true, start: 48_000, end: 480_000 } });
    expect(container.querySelector(".analysis-result-meta [role=status]")?.textContent).toBe("Analysis range changed");
    await render(baseProps);
    expect(container.querySelector(".analysis-result-meta [role=status]")?.textContent).toBe("Analysis range changed");
    expect(button("Analyze").disabled).toBe(true);
  });

  it("explains why a 2 s render has no 3 s maximum", async () => {
    const fixture = makeResult();
    mockAnalyze(() => Promise.resolve(makeResult({ analysis: { ...fixture.analysis, frames: 96_000,
      loudness: { ...fixture.analysis.loudness!, max_short_term_lufs: null } } })));
    await render();
    await click(button("Analyze"));
    expect(container.querySelector(".analysis-hero")?.textContent).toContain("— (range is under 3 seconds)");
  });

  it("does not call an audible 0.2 s render silent just because integrated LUFS is missing", async () => {
    const fixture = makeResult();
    mockAnalyze(() => Promise.resolve(makeResult({ analysis: { ...fixture.analysis, frames: 9_600,
      loudness: { ...fixture.analysis.loudness!, integrated_lufs: null, max_short_term_lufs: null } } })));
    await render();
    await click(button("Analyze"));
    expect(container.querySelector(".analysis-banner.info")?.textContent).toContain("range is under 0.4 seconds");
    expect(container.querySelector('[data-chip="peak"] .analysis-check-value')?.textContent).toBe("0.4 dBTP");
    expect(container.textContent).not.toContain("is silent");
  });

  it("still shows measured peak and 3 s maximum for a quiet signal below the integrated gate", async () => {
    const fixture = makeResult();
    mockAnalyze(() => Promise.resolve(makeResult({ analysis: { ...fixture.analysis, frames: 144_000,
      loudness: { integrated_lufs: null, max_short_term_lufs: -84, true_peak_dbtp: -81 } } })));
    await render();
    await click(button("Analyze"));
    expect(container.querySelector(".analysis-banner.info")?.textContent).toContain("below the threshold");
    expect(container.querySelector(".analysis-hero")?.textContent).toContain("Max (3 s) −84.0");
    expect(container.querySelector('[data-chip="peak"] .analysis-check-value')?.textContent).toBe("−81.0 dBTP");
  });

  it("explains silent renders separately from a missing window", async () => {
    mockAnalyze(() => Promise.resolve(
      makeResult({
        analysis: {
          sample_rate: 48_000,
          channels: 2,
          frames: 100,
          loudness: { integrated_lufs: null, max_short_term_lufs: null, true_peak_dbtp: -Infinity },
          spectrum: null,
          diagnostics: null,
        },
        stereo: null,
      }),
    ));
    await render();
    await click(button("Analyze"));
    expect(container.textContent).toContain("silent");
    expect(container.querySelector(".analysis-targets")).toBeNull();
  });

  it("warns when the range was truncated or the render was degraded", async () => {
    mockAnalyze(() => Promise.resolve(
      makeResult({ truncated: true, fidelity: { status: "degraded", warnings: [] } }),
    ));
    await render();
    await click(button("Analyze"));
    expect(container.textContent).toContain("only the first part was measured");
    expect(container.textContent).toContain("plug-ins were unavailable");
  });

  it("explains skipped automation without displaying its code", async () => {
    mockAnalyze(() => Promise.resolve(makeResult({ fidelity: {
      status: "degraded", warnings: [{ code: "plugin_automation_skipped", instance_id: null }],
    } })));
    await render();
    await click(button("Analyze"));
    expect(container.textContent).toContain("An automation lane was skipped");
    expect(container.textContent).not.toContain("plugin_automation_skipped");
  });

  it("keeps the result across unmount and remount", async () => {
    mockAnalyze(() => Promise.resolve(makeResult()));
    await render();
    await click(button("Analyze"));
    await act(async () => root.unmount());
    root = createRoot(container);
    await render();
    expect(container.textContent).toContain("−9.2");
    expect(button("Analyze")).toBeTruthy();
  });

  it("lands an in-flight analysis in the store after the panel unmounts", async () => {
    let resolve!: (value: ProjectAnalysisResult) => void;
    mockAnalyze(() => new Promise<ProjectAnalysisResult>((r) => { resolve = r; }));
    await render();
    await click(button("Analyze"));
    await act(async () => root.unmount());
    root = createRoot(container);
    await render();
    expect(button("Analyzing…").disabled).toBe(true);
    await act(async () => resolve(makeResult()));
    expect(container.textContent).toContain("−9.2");
    expect(button("Analyze").disabled).toBe(false);
  });

  it("remembers the selected scope across remounts", async () => {
    const loopProps = { ...baseProps, loop: { enabled: true, start: 48_000, end: 96_000 } };
    await render(loopProps);
    await click(button("Loop range"));
    await act(async () => root.unmount());
    root = createRoot(container);
    await render(loopProps);
    expect(button("Loop range").getAttribute("aria-pressed")).toBe("true");
    expect(container.querySelector(".analysis-track-peaks")).toBeNull();
  });

  it("places the stale marker next to the measurement time without dimming the result", async () => {
    mockAnalyze(() => Promise.resolve(makeResult()));
    await render();
    await click(button("Analyze"));
    expect(container.querySelector(".analysis-result-meta [role=status]")).toBeNull();
    await render({ ...baseProps, revision: 9 });
    expect(container.querySelector(".analysis-result-meta [role=status]")?.textContent).toBe("Changed");
    await click(button("Reanalyze"));
    expect(mockInvoke.mock.calls.filter(([command]) => command === "analyze_project")).toHaveLength(2);
  });

  it("renders summary verdict chips with severities", async () => {
    mockAnalyze(() => Promise.resolve(makeResult()));
    await render();
    await click(button("Analyze"));
    const sev = (id: string) => container.querySelector(`[data-chip="${id}"]`)?.getAttribute("data-severity");
    expect(sev("peak")).toBe("danger");
    expect(sev("loudness")).toBe("warn");
    expect(sev("clipping")).toBe("danger");
    expect(sev("stereo")).toBe("ok");
    expect(container.querySelectorAll(".analysis-check[aria-expanded=false]")).toHaveLength(5);
  });

  it("flags unbalanced spectrum bands", async () => {
    mockAnalyze(() => Promise.resolve(makeResult()));
    await render();
    await click(button("Analyze"));
    // low_db - mid_db = 10 (ok), high_mid - mid = -6 (ok); force imbalance below.
    expect(container.querySelectorAll("[data-flagged]").length).toBe(0);
    mockAnalyze(() => Promise.resolve(makeResult({
      analysis: {
        ...makeResult().analysis,
        spectrum: {
          bands: { low_db: -5, low_mid_db: -18, mid_db: -30, high_mid_db: -40, high_db: -50 },
          centroid_hz: 900,
          crest_factor_db: 9,
        },
      },
    })));
    await click(button("Analyze"));
    expect(container.querySelectorAll("[data-flagged]").length).toBe(1);
    expect(container.querySelector('[data-chip="balance"]')?.getAttribute("data-severity")).toBe("warn");
  });
});
