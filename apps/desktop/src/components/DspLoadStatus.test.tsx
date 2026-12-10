// @vitest-environment jsdom

import React, { act } from "react";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { createRoot } from "react-dom/client";
import { describe, expect, it, vi } from "vitest";
import { DspLoadStatus } from "./DspLoadStatus";
import { I18nProvider } from "../i18n";
import type { BackendStatus } from "../types";

// @ts-expect-error IS_REACT_ACT_ENVIRONMENT is standard for React 18/19
globalThis.IS_REACT_ACT_ENVIRONMENT = true;

const mockInvoke = vi.fn();
vi.mock("@tauri-apps/api/core", () => ({ invoke: (...args: unknown[]) => mockInvoke(...args) }));

describe("DspLoadStatus", () => {
  it("treats a missing runtime reading as not measured instead of crashing", async () => {
    mockInvoke.mockResolvedValue(null);
    const container = document.createElement("div");
    document.body.append(container);
    const root = createRoot(container);
    const backend = { state: "running", actual_sample_rate: 48_000, actual_buffer_size: 256 } as BackendStatus;
    await act(async () => {
      root.render(<I18nProvider><DspLoadStatus backend={backend} playing onBufferSettings={() => {}} /></I18nProvider>);
    });
    await act(async () => { await Promise.resolve(); });
    expect(mockInvoke).toHaveBeenCalledWith("get_audio_runtime_metrics");
    expect(container.textContent).toContain("—");
    act(() => root.unmount());
    container.remove();
  });

  it("dims the stopped reading but keeps xrun danger and the panel reachable", async () => {
    const container = document.createElement("div");
    document.body.append(container);
    const root = createRoot(container);
    const backend = { state: "running", actual_sample_rate: 48_000, actual_buffer_size: 256 } as BackendStatus;
    const metrics = (xrun_count: number) => ({ callback_timing_kind: "ProcessingDuration", callback_median_ns: 800_000, callback_p99_ns: 1_200_000, callback_worst_ns: 1_500_000, xrun_count });
    const render = async (playing: boolean, xruns: number) => {
      mockInvoke.mockResolvedValue(metrics(xruns));
      await act(async () => {
        root.render(<I18nProvider><DspLoadStatus key={`${playing}-${xruns}`} backend={backend} playing={playing} onBufferSettings={() => {}} /></I18nProvider>);
      });
      await act(async () => { await Promise.resolve(); });
      return container.querySelector<HTMLButtonElement>(".dsp-load-trigger")!;
    };
    expect((await render(false, 0)).classList.contains("dsp-load-idle")).toBe(true);
    expect((await render(true, 0)).classList.contains("dsp-load-idle")).toBe(false);
    expect((await render(false, 3)).classList.contains("dsp-load-idle")).toBe(false);
    const css = readFileSync(resolve(__dirname, "dsp-load.css"), "utf8");
    expect(css).toMatch(/\.dsp-load-trigger\.dsp-load-idle:not\(:hover, :focus-visible, \[aria-expanded="true"\]\) \{ opacity: \.65; \}/);
    act(() => root.unmount());
    container.remove();
  });
});
