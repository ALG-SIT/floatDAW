// @vitest-environment jsdom

import React, { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { AnalysisPanel, type AnalysisPanelProps } from "./AnalysisPanel";
import { I18nProvider } from "../i18n";
import { resetAnalysisForTest } from "../analysisStore";
import { resetMeteringForTest, updateMetering } from "../meteringStore";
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
  revision: 7,
  loop: { enabled: false, start: 0, end: 0 },
  tracks: [
    { track_id: "t1", name: "Kick", kind: "audio" },
    { track_id: "t2", name: "Lead", kind: "midi" },
    { track_id: "m", name: "Master", kind: "master" },
  ],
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
  resetMeteringForTest();
  resetAnalysisForTest();
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
});

describe("AnalysisPanel", () => {
  it("shows an empty prompt before any analysis and does not call the backend", async () => {
    await render();
    expect(container.textContent).toContain("Render the mix offline");
    const controls = container.querySelector(".analysis-controls");
    expect(controls?.firstElementChild?.textContent).toBe("Analyze mix");
    expect(controls?.lastElementChild?.getAttribute("aria-label")).toBe("Analysis range");
    expect(mockInvoke).not.toHaveBeenCalledWith("analyze_project", expect.anything());
  });

  it("analyzes the whole project and renders loudness, targets, spectrum, stereo and clipping", async () => {
    mockAnalyze(() => Promise.resolve(makeResult()));
    await render();
    await click(button("Analyze mix"));
    expect(mockInvoke).toHaveBeenCalledWith("analyze_project", { range: null });
    const text = container.textContent ?? "";
    expect(text).toContain("-9.2");
    expect(text).toContain("above 0 dBTP");
    expect(text).toContain("Streaming (Spotify, YouTube)");
    expect(container.querySelector('[data-target="streaming"]')?.textContent).toContain("4.8 dB louder");
    expect(container.querySelector('[data-target="club"]')?.textContent).toContain("On target");
    // LUFS gauge, true-peak bar, 5 spectrum bands, correlation meter (track peaks have no tracks with signal yet but still render bars).
    expect(container.querySelectorAll('.analysis-results [role="meter"]').length).toBe(8);
    expect(container.querySelector('[aria-label="Integrated loudness gauge (LUFS)"]')?.getAttribute("aria-valuenow")).toBe("-9.2");
    expect(text).toContain("0.62");
    expect(text).toContain("1 clipped section");
    expect(text).toContain("0:02.0");
    expect(container.querySelector(".analysis-banner.warn")).toBeNull();
  });

  it("passes the loop region as the analysis range when selected", async () => {
    mockAnalyze(() => Promise.resolve(makeResult()));
    await render({ ...baseProps, loop: { enabled: true, start: 48_000, end: 96_000 } });
    await click(button("Loop region"));
    await click(button("Analyze mix"));
    expect(mockInvoke).toHaveBeenCalledWith("analyze_project", {
      range: { start_sample: 48_000, end_sample: 96_000 },
    });
  });

  it("disables the loop scope when no loop region is active", async () => {
    await render();
    expect(button("Loop region").disabled).toBe(true);
  });

  it("shows a loading state while rendering", async () => {
    let resolve!: (value: ProjectAnalysisResult) => void;
    mockAnalyze(() => new Promise<ProjectAnalysisResult>((r) => { resolve = r; }));
    await render();
    await click(button("Analyze mix"));
    expect(container.querySelector('[role="status"]')?.textContent).toContain("Rendering the mix");
    expect(button("Analyzing…").disabled).toBe(true);
    await act(async () => resolve(makeResult()));
    expect(container.textContent).not.toContain("Rendering the mix");
    expect(button("Analyze again")).toBeTruthy();
  });

  it("shows an error and allows retry", async () => {
    mockAnalyze(() => Promise.reject("There is no audio to analyze in the requested range."));
    await render();
    await click(button("Analyze mix"));
    expect(container.querySelector('[role="alert"]')?.textContent).toContain("There is no audio to analyze");
    mockAnalyze(() => Promise.resolve(makeResult()));
    await click(button("Analyze mix"));
    expect(container.querySelector('[role="alert"]')).toBeNull();
    expect(container.textContent).toContain("Loudness");
  });

  it("marks the result stale when the project revision changes", async () => {
    mockAnalyze(() => Promise.resolve(makeResult()));
    await render();
    await click(button("Analyze mix"));
    expect(container.textContent).not.toContain("The project changed after this analysis");
    await render({ ...baseProps, revision: 8 });
    expect(container.textContent).toContain("The project changed after this analysis");
  });

  it("explains silent renders instead of showing numbers", async () => {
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
    await click(button("Analyze mix"));
    expect(container.textContent).toContain("silent");
    expect(container.querySelector(".analysis-targets")).toBeNull();
  });

  it("warns when the range was truncated or the render was degraded", async () => {
    mockAnalyze(() => Promise.resolve(
      makeResult({ truncated: true, fidelity: { status: "degraded", warnings: [] } }),
    ));
    await render();
    await click(button("Analyze mix"));
    expect(container.textContent).toContain("only the first part was measured");
    expect(container.textContent).toContain("plug-ins were unavailable");
  });

  it("lists live track peaks loudest first, skips the master and resets on demand", async () => {
    await render();
    expect(container.textContent).toContain("no signal yet");
    await act(async () => {
      updateMetering({ tracks: { t1: [0.5, 0.25], t2: [1.0, 0.1], m: [1, 1] } });
    });
    const rows = Array.from(container.querySelectorAll(".analysis-track-peaks li")).map((li) => li.textContent);
    expect(rows).toEqual(["Lead0.0 dBFS", "Kick-6.0 dBFS"]);
    await click(button("Reset"));
    expect(container.textContent).toContain("no signal yet");
  });

  it("keeps the result across unmount and remount", async () => {
    mockAnalyze(() => Promise.resolve(makeResult()));
    await render();
    await click(button("Analyze mix"));
    await act(async () => root.unmount());
    root = createRoot(container);
    await render();
    expect(container.textContent).toContain("-9.2");
    expect(button("Analyze again")).toBeTruthy();
  });

  it("lands an in-flight analysis in the store after the panel unmounts", async () => {
    let resolve!: (value: ProjectAnalysisResult) => void;
    mockAnalyze(() => new Promise<ProjectAnalysisResult>((r) => { resolve = r; }));
    await render();
    await click(button("Analyze mix"));
    await act(async () => root.unmount());
    root = createRoot(container);
    await render();
    expect(button("Analyzing…").disabled).toBe(true);
    await act(async () => resolve(makeResult()));
    expect(container.textContent).toContain("-9.2");
    expect(button("Analyze again").disabled).toBe(false);
  });

  it("remembers the scope and the peak hold across remounts", async () => {
    const loopProps = { ...baseProps, loop: { enabled: true, start: 48_000, end: 96_000 } };
    await render(loopProps);
    await click(button("Loop region"));
    await act(async () => {
      updateMetering({ tracks: { t1: [0.5, 0.25] } });
    });
    await act(async () => root.unmount());
    resetMeteringForTest();
    root = createRoot(container);
    await render(loopProps);
    expect(button("Loop region").getAttribute("aria-pressed")).toBe("true");
    expect(container.textContent).toContain("-6.0 dBFS");
  });

  it("emphasises re-analysis when stale", async () => {
    mockAnalyze(() => Promise.resolve(makeResult()));
    await render();
    await click(button("Analyze mix"));
    expect(button("Analyze again").classList.contains("prominent")).toBe(false);
    await render({ ...baseProps, revision: 9 });
    expect(button("Analyze again").classList.contains("prominent")).toBe(true);
  });

  it("renders summary verdict chips with severities", async () => {
    mockAnalyze(() => Promise.resolve(makeResult()));
    await render();
    await click(button("Analyze mix"));
    const sev = (id: string) => container.querySelector(`[data-chip="${id}"]`)?.getAttribute("data-severity");
    expect(sev("peak")).toBe("danger");
    expect(sev("loudness")).toBe("warn");
    expect(sev("clipping")).toBe("danger");
    expect(sev("stereo")).toBe("ok");
    expect(container.querySelector(".analysis-verdict")?.textContent).toContain("worth checking");
  });

  it("flags unbalanced spectrum bands and draws clip ticks", async () => {
    mockAnalyze(() => Promise.resolve(makeResult()));
    await render();
    await click(button("Analyze mix"));
    // low_db - mid_db = 10 (ok), high_mid - mid = -6 (ok); force imbalance below.
    expect(container.querySelectorAll("[data-flagged]").length).toBe(0);
    expect(container.querySelectorAll(".g-clip").length).toBe(1);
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
    await click(button("Analyze again"));
    expect(container.querySelectorAll("[data-flagged]").length).toBe(1);
    expect(container.querySelector('[data-chip="balance"]')?.getAttribute("data-severity")).toBe("warn");
  });
});
