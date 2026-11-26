// @vitest-environment jsdom

import React, { act } from "react";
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
});
