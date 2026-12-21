// @vitest-environment jsdom

import React, { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { InstrumentCatalogPicker } from "./InstrumentCatalogPicker";
import type { PluginCatalogEntry } from "../types";

// @ts-expect-error IS_REACT_ACT_ENVIRONMENT is standard for React 18/19
globalThis.IS_REACT_ACT_ENVIRONMENT = true;

const instruments: PluginCatalogEntry[] = [{
  id: "vst3:massive-x",
  backend: "vst3",
  support: "stable" as const,
  name: "Massive X",
  role: "instrument",
  available: true,
  enabled: true,
  bundle_path: "/Library/Audio/Plug-Ins/VST3/Massive X.vst3",
}];

describe("InstrumentCatalogPicker across mounted surfaces", () => {
  let container: HTMLDivElement;
  let root: ReturnType<typeof createRoot>;

  beforeEach(() => {
    container = document.createElement("div");
    document.body.appendChild(container);
    root = createRoot(container);
  });

  afterEach(() => {
    act(() => root.unmount());
    container.remove();
  });

  it("keeps the device-chain menu open when the Browser surface is mounted too", async () => {
    const onInsert = vi.fn();
    await act(async () => root.render(<>
      <InstrumentCatalogPicker
        ariaLabel="Browser instrument picker"
        builtinEntries={[]}
        catalog={instruments}
        trigger="Browser instrument"
        onInsert={vi.fn()}
      />
      <InstrumentCatalogPicker
        ariaLabel="Device-chain instrument picker"
        builtinEntries={[]}
        catalog={instruments}
        trigger="Device-chain instrument"
        onInsert={onInsert}
      />
    </>));

    const deviceTrigger = [...container.querySelectorAll("button")]
      .find((button) => button.textContent === "Device-chain instrument")!;
    const browserTrigger = [...container.querySelectorAll("button")]
      .find((button) => button.textContent === "Browser instrument")!;
    await act(async () => deviceTrigger.click());

    expect(deviceTrigger.getAttribute("aria-expanded")).toBe("true");
    expect(browserTrigger.getAttribute("aria-expanded")).toBe("false");
    expect(document.body.querySelectorAll('[role="dialog"][aria-label="Device-chain instrument picker"]')).toHaveLength(1);

    await act(async () => new Promise((resolve) => window.setTimeout(resolve, 25)));
    expect(document.body.querySelector('[role="dialog"][aria-label="Device-chain instrument picker"]')).not.toBeNull();

    await act(async () => document.querySelector<HTMLButtonElement>(".catalog-pane button")!.click());
    const instrumentButton = [...document.body.querySelectorAll("button")]
      .find((button) => button.textContent?.includes("Massive X"));
    expect(instrumentButton).toBeDefined();
    await act(async () => instrumentButton!.click());
    expect(onInsert).not.toHaveBeenCalled();
    await act(async () => document.querySelector<HTMLButtonElement>(".catalog-pane:last-child button")!.click());
    expect(onInsert).toHaveBeenCalledWith(instruments[0]);
    expect(deviceTrigger.getAttribute("aria-expanded")).toBe("false");
  });
});
