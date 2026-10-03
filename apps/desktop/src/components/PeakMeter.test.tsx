// @vitest-environment jsdom

import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import React from "react";
import { act } from "react";
import { createRoot } from "react-dom/client";
import PeakMeter from "./PeakMeter";

// React 19 flags act() usage through this global.
(globalThis as unknown as { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

function mount(level: [number, number]) {
  const host = document.createElement("div");
  document.body.append(host);
  const root = createRoot(host);
  const render = (next: [number, number]) =>
    act(() => root.render(<PeakMeter level={next} orientation="horizontal" />));
  render(level);
  return {
    host,
    render,
    meter: () => host.querySelector(".peak-meter")!,
    unmount: () => act(() => root.unmount()),
  };
}

describe("PeakMeter clip indication", () => {
  beforeEach(() => vi.useFakeTimers());
  afterEach(() => {
    vi.runOnlyPendingTimers();
    vi.useRealTimers();
    document.body.innerHTML = "";
  });

  it("does not mark a level at or below full scale as clipped", () => {
    const view = mount([1, 0.5]);
    expect(view.meter().className).not.toContain("clipped");
    view.unmount();
  });

  it("clears the clip indication on its own instead of latching forever", () => {
    const view = mount([1.4, 0.2]);
    expect(view.meter().className).toContain("clipped");

    // Signal falls back to a normal level; the indication must not stay lit.
    view.render([0.2, 0.2]);
    expect(view.meter().className).toContain("clipped");
    act(() => void vi.advanceTimersByTime(2600));
    expect(view.meter().className).not.toContain("clipped");
    view.unmount();
  });

  it("clears the clip indication when the meter is clicked", () => {
    const view = mount([2, 2]);
    expect(view.meter().className).toContain("clipped");
    act(() => view.meter().dispatchEvent(new MouseEvent("click", { bubbles: true })));
    expect(view.meter().className).not.toContain("clipped");
    view.unmount();
  });

  it("holds the peak marker above a level that has already fallen away", () => {
    const view = mount([0.9, 0.9]);
    const holdWidth = () => (view.meter().querySelector(".peak-meter-hold") as HTMLElement).style.left;
    const loud = holdWidth();

    view.render([0.001, 0.001]);
    const afterOneDrop = holdWidth();
    expect(afterOneDrop).not.toEqual("0%");
    expect(parseFloat(afterOneDrop)).toBeLessThan(parseFloat(loud));
    view.unmount();
  });

  it("decays a held peak to silence even when no new level tuple arrives", () => {
    const view = mount([0.9, 0.9]);
    view.render([0, 0]);
    act(() => void vi.advanceTimersByTime(3000));
    expect((view.meter().querySelector(".peak-meter-hold") as HTMLElement).style.left).toBe("0%");
    expect((view.meter().querySelector("i") as HTMLElement).style.width).toBe("0%");
    view.unmount();
  });
});
