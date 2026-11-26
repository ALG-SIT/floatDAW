// @vitest-environment jsdom

import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import React from "react";
import { act } from "react";
import { createRoot } from "react-dom/client";
import PeakMeter from "./PeakMeter";
import { resetMeteringForTest, updateMetering } from "../meteringStore";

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
    expect((view.meter().querySelector("i") as HTMLElement).style.transition).toBe("none");
    expect((view.meter().querySelector(".peak-meter-hold") as HTMLElement).style.transition).toBe("none");
    const loud = holdWidth();

    view.render([0.001, 0.001]);
    expect((view.meter().querySelector("i") as HTMLElement).style.transition).toBe("width 80ms linear");
    expect((view.meter().querySelector(".peak-meter-hold") as HTMLElement).style.transition).toBe("left 100ms linear");
    const afterOneDrop = holdWidth();
    expect(afterOneDrop).not.toEqual("0%");
    expect(parseFloat(afterOneDrop)).toBeLessThan(parseFloat(loud));
    view.unmount();
  });

  it("shows rising levels immediately and eases only falling levels", () => {
    const view = mount([0.3, 0.4]);
    const levels = () => Array.from(view.meter().querySelectorAll("i")) as HTMLElement[];
    expect(levels().every((level) => level.style.transition === "none")).toBe(true);

    view.render([0.1, 0.2]);
    expect(levels().map((level) => level.style.transition)).toEqual([
      "width 80ms linear",
      "width 80ms linear",
    ]);

    view.render([0.8, 0.9]);
    expect(levels().every((level) => level.style.transition === "none")).toBe(true);
    view.unmount();
  });

  it("keeps hook order when a track meter appears and disappears", () => {
    const host = document.createElement("div");
    document.body.append(host);
    const root = createRoot(host);
    act(() => root.render(<PeakMeter trackId="track-1" />));
    expect(host.querySelector(".peak-meter")).toBeNull();

    act(() => updateMetering({ tracks: { "track-1": [0.4, 0.5] } }));
    expect(host.querySelector(".peak-meter")).not.toBeNull();
    act(() => updateMetering({ tracks: {} }));
    expect(host.querySelector(".peak-meter")).toBeNull();

    act(() => root.unmount());
    resetMeteringForTest();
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

describe("PeakMeter decorative per-channel hold", () => {
  beforeEach(() => vi.useFakeTimers());
  afterEach(() => { vi.runOnlyPendingTimers(); vi.useRealTimers(); document.body.innerHTML = ""; });

  it("holds the left and right peaks separately on the fader meter", () => {
    const host = document.createElement("div"); document.body.append(host);
    const root = createRoot(host);
    const scale = (v: number) => v; // linear so positions read back directly
    const render = (level: [number, number]) => act(() => root.render(<PeakMeter level={level} orientation="horizontal" decorative scale={scale} />));
    render([0.8, 0.3]);
    render([0.1, 0.1]);
    const left = host.querySelector<HTMLElement>(".peak-meter-hold.left")!;
    const right = host.querySelector<HTMLElement>(".peak-meter-hold.right")!;
    expect(parseFloat(left.style.left)).toBeGreaterThan(70);
    expect(parseFloat(right.style.left)).toBeGreaterThan(25);
    expect(parseFloat(right.style.left)).toBeLessThan(35);
    // Neither marker is a button or focus stop.
    expect(host.querySelector("button")).toBeNull();
    act(() => root.unmount());
  });
});

describe("PeakMeter idle rendering", () => {
  beforeEach(() => vi.useFakeTimers());
  afterEach(() => { vi.runOnlyPendingTimers(); vi.useRealTimers(); document.body.innerHTML = ""; });

  it("does not re-render a silent meter on every decay tick", () => {
    const host = document.createElement("div"); document.body.append(host);
    const root = createRoot(host);
    let renders = 0;
    function Probe() { renders++; return <PeakMeter level={[0, 0]} orientation="horizontal" decorative />; }
    act(() => root.render(<React.Profiler id="m" onRender={() => { renders++; }}><Probe /></React.Profiler>));
    const before = renders;
    for (let tick = 0; tick < 10; tick++) act(() => void vi.advanceTimersByTime(100));
    // React may render once more before it bails out of an unchanged state; ten ticks must not mean ten renders.
    expect(renders - before).toBeLessThanOrEqual(1);
    act(() => root.unmount());
  });
});
