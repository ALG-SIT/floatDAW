// @vitest-environment jsdom

import React, { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { TempoChange } from "../types";
import { TempoLane } from "./TempoLane";

// @ts-expect-error React act support is enabled by the jsdom test environment.
globalThis.IS_REACT_ACT_ENVIRONMENT = true;

const changes: TempoChange[] = [
  { id: "origin", start_beat: 0, start_sample: 0, bpm: 120, curve: "constant" },
  { id: "change-1", start_beat: 960_000, start_sample: 24_000, bpm: 90, curve: "constant" },
];
const t = (key: string, vars?: Record<string, string | number>) => key === "tempomap.editBpmAtBar" ? `${vars?.bpm} BPM` : key;

describe("TempoLane", () => {
  let container: HTMLDivElement;
  let root: ReturnType<typeof createRoot>;
  beforeEach(() => {
    vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(null);
    container = document.createElement("div"); document.body.appendChild(container); root = createRoot(container);
  });
  afterEach(async () => { await act(async () => root.unmount()); container.remove(); vi.restoreAllMocks(); });
  const renderLane = async (props: Partial<React.ComponentProps<typeof TempoLane>> = {}) => {
    const handlers = { onAdd: vi.fn(), onSetBpm: vi.fn(), onMove: vi.fn(), onDelete: vi.fn(), onUpdate: vi.fn() };
    await act(async () => root.render(<TempoLane changes={changes} currentBpm={120} startTick={0} endTick={4_000_000} width={620} t={t as React.ComponentProps<typeof TempoLane>["t"]} {...handlers} {...props} />));
    return handlers;
  };

  it("uses the arrangement's shared ruler and left heading without duplicate chrome", async () => {
    await renderLane({ showHeader: false, axisWidth: 0, height: 110 });
    expect(container.querySelector(".tempo-lane-title")).toBeNull();
    expect(container.querySelector(".tempo-lane-ruler")).toBeNull();
    expect(container.querySelectorAll(".tempo-lane-node")).toHaveLength(2);
    expect(container.querySelector<HTMLElement>(".tempo-lane-plot")?.style.height).toBe("110px");
  });

  it("provides accessible tempo nodes and keeps the origin immovable and undeletable", async () => {
    const handlers = await renderLane({ height: 88 });
    const origin = container.querySelector<HTMLButtonElement>(".tempo-lane-node.origin")!;
    expect(origin.getAttribute("aria-label")).toContain("120.0 BPM");
    expect(container.querySelector<HTMLElement>(".tempo-lane")?.style.height).toBe("88px");
    expect(container.querySelector<HTMLElement>(".tempo-lane-chip")?.textContent).toBe("120.0 BPM");
    await act(async () => origin.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowRight", bubbles: true })));
    await act(async () => origin.click());
    const beat = container.querySelector<HTMLInputElement>('input[type="number"][min="0"]')!;
    expect(beat.disabled).toBe(true);
    expect(container.querySelector(".tempo-lane-controls .danger-text")).toBeNull();
    const bpm = container.querySelector<HTMLInputElement>('input[min="20"]')!;
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(bpm, "130");
    await act(async () => { bpm.dispatchEvent(new Event("input", { bubbles: true })); container.querySelector("form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true })); });
    expect(handlers.onSetBpm).toHaveBeenCalledWith("origin", 130);
    expect(handlers.onUpdate).not.toHaveBeenCalled();
  });

  it("labels ruler beats using the active 3/4 meter", async () => {
    await renderLane({
      endTick: 3_840_000,
      meterSegments: [{ id: "three-four", start_beat: 0, time_signature: { numerator: 3, denominator: 4 } }],
    });
    const labels = [...container.querySelectorAll<HTMLElement>(".tempo-lane-ruler span")].map(label => label.textContent);
    expect(labels).toEqual(["1", "1.2", "1.3", "2", "2.2"]);
  });

  it("adds a valid tempo through the existing callback contract and rejects out-of-range BPM", async () => {
    const handlers = await renderLane();
    const add = [...container.querySelectorAll("button")].find(button => button.textContent?.includes("tempomap.addChange"))!;
    await act(async () => add.click());
    const bpm = container.querySelector<HTMLInputElement>('input[max="400"]')!;
    const beat = container.querySelector<HTMLInputElement>('input[min="0"]')!;
    const set = (input: HTMLInputElement, value: string) => { Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, value); input.dispatchEvent(new Event("input", { bubbles: true })); input.dispatchEvent(new Event("change", { bubbles: true })); };
    await act(async () => { set(bpm, "410"); set(beat, "3"); });
    await act(async () => container.querySelector("form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true })));
    expect(handlers.onAdd).not.toHaveBeenCalled();
    expect(container.querySelector('[role="alert"]')).not.toBeNull();
    await act(async () => { set(bpm, "96"); container.querySelector("form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true })); });
    expect(handlers.onAdd).toHaveBeenCalledWith(3, 96);
  });

  it("submits simultaneous BPM and position edits through one atomic update callback", async () => {
    const handlers = await renderLane();
    await act(async () => container.querySelectorAll<HTMLButtonElement>(".tempo-lane-node")[1].click());
    const bpm = container.querySelector<HTMLInputElement>('input[min="20"]')!;
    const beat = container.querySelector<HTMLInputElement>('input[min="0"]')!;
    const set = (input: HTMLInputElement, value: string) => { Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, value); input.dispatchEvent(new Event("input", { bubbles: true })); input.dispatchEvent(new Event("change", { bubbles: true })); };
    await act(async () => { set(bpm, "105"); set(beat, "3"); });
    await act(async () => container.querySelector("form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true })));
    expect(handlers.onUpdate).toHaveBeenCalledTimes(1);
    expect(handlers.onUpdate).toHaveBeenCalledWith("change-1", 3, 105);
    expect(handlers.onSetBpm).not.toHaveBeenCalled();
    expect(handlers.onMove).not.toHaveBeenCalled();
  });

  it("keeps both drafts when the atomic update callback rejects the batch", async () => {
    const onUpdate = vi.fn().mockResolvedValue(false);
    await renderLane({ onUpdate });
    await act(async () => container.querySelectorAll<HTMLButtonElement>(".tempo-lane-node")[1].click());
    const bpm = container.querySelector<HTMLInputElement>('input[min="20"]')!;
    const beat = container.querySelector<HTMLInputElement>('input[min="0"]')!;
    const set = (input: HTMLInputElement, value: string) => { Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, value); input.dispatchEvent(new Event("input", { bubbles: true })); input.dispatchEvent(new Event("change", { bubbles: true })); };
    await act(async () => { set(bpm, "105"); set(beat, "3"); });
    await act(async () => container.querySelector("form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true })));
    expect(onUpdate).toHaveBeenCalledWith("change-1", 3, 105);
    expect(container.querySelector("form")).not.toBeNull();
    expect(container.querySelector('[role="alert"]')).not.toBeNull();
    expect(bpm.value).toBe("105");
    expect(beat.value).toBe("3");
  });

  it("uses the same rounded BPM ticks for grid labels after editing the tempo", async () => {
    await renderLane({ changes: [{ ...changes[0]!, bpm: 120 }, { ...changes[1]!, bpm: 100 }] });
    expect([...container.querySelectorAll(".tempo-lane-axis-value")].map(node => node.textContent)).toEqual(["100", "120"]);
  });

  it("keeps lane keys from reaching the Piano Roll while preserving form key behavior", async () => {
    const parentKeydown = vi.fn();
    await act(async () => root.render(<div onKeyDown={parentKeydown}><TempoLane changes={changes} currentBpm={120} startTick={0} endTick={4_000_000} width={620} t={t as React.ComponentProps<typeof TempoLane>["t"]} onAdd={vi.fn()} onSetBpm={vi.fn()} onMove={vi.fn()} onDelete={vi.fn()} onUpdate={vi.fn()} /></div>));
    const origin = container.querySelector<HTMLButtonElement>(".tempo-lane-node.origin")!;
    await act(async () => origin.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowRight", bubbles: true, cancelable: true })));
    expect(parentKeydown).not.toHaveBeenCalled();
    await act(async () => origin.click());
    const bpm = container.querySelector<HTMLInputElement>('input[min="20"]')!;
    const arrow = new KeyboardEvent("keydown", { key: "ArrowLeft", bubbles: true, cancelable: true });
    await act(async () => bpm.dispatchEvent(arrow));
    expect(arrow.defaultPrevented).toBe(false);
    expect(parentKeydown).not.toHaveBeenCalled();
  });
});
