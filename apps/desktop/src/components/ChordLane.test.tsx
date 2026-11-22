// @vitest-environment jsdom

import React, { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Harmony } from "../types";
import { TICKS_PER_QUARTER } from "../harmony";
import { ChordLane } from "./ChordLane";

// @ts-expect-error React act support is enabled by the jsdom test environment.
globalThis.IS_REACT_ACT_ENVIRONMENT = true;

const BAR = 4 * TICKS_PER_QUARTER;
// 100 px per bar.
const PX = 100 / BAR;
const harmony: Harmony = {
  key_signatures: [{ id: "k", position: 0, tonic: 0, mode: "major" }],
  chords: [
    { id: "c", start: 0, length: BAR, symbol: { root: 0, quality: "major" } },
    { id: "am", start: 2 * BAR, length: BAR, symbol: { root: 9, quality: "minor" } },
  ],
};
const t = (key: string, vars?: Record<string, string | number>) => (vars?.name ? `${key}:${vars.name}` : key);

describe("ChordLane", () => {
  let container: HTMLDivElement;
  let root: ReturnType<typeof createRoot>;
  beforeEach(() => {
    container = document.createElement("div");
    document.body.appendChild(container);
    root = createRoot(container);
    // jsdom has no layout; pointer capture is a no-op here.
    HTMLElement.prototype.setPointerCapture = () => undefined;
    // jsdom has no layout: derive rectangles from inline left/width so edge hit-testing works.
    vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (this: HTMLElement) {
      const left = parseFloat(this.style.left) || 0;
      const width = parseFloat(this.style.width) || 0;
      return { left, right: left + width, top: 0, bottom: 28, width, height: 28, x: left, y: 0, toJSON: () => ({}) } as DOMRect;
    });
  });
  afterEach(async () => {
    await act(async () => root.unmount());
    container.remove();
    vi.restoreAllMocks();
  });

  const renderLane = async (props: Partial<React.ComponentProps<typeof ChordLane>> = {}) => {
    const handlers = { onUpsertChord: vi.fn(), onDeleteChord: vi.fn(), onUpsertKey: vi.fn(), onDeleteKey: vi.fn(), onAudition: vi.fn() };
    await act(async () => root.render(
      <ChordLane harmony={harmony} startTick={0} endTick={8 * BAR} width={800}
        tickToX={tick => tick * PX} xToTick={x => x / PX}
        snapTick={tick => Math.round(tick / BAR) * BAR}
        barStartAt={tick => Math.floor(tick / BAR) * BAR} barLengthAt={() => BAR}
        t={t as React.ComponentProps<typeof ChordLane>["t"]} {...handlers} {...props} />,
    ));
    return handlers;
  };
  const blocks = () => [...container.querySelectorAll<HTMLElement>(".chord-block")];
  const pointer = (type: string, target: Element, clientX: number) => {
    const event = new PointerEvent(type, { bubbles: true, cancelable: true, clientX, button: 0, pointerId: 1 });
    target.dispatchEvent(event);
  };

  it("renders key and chord names at timeline positions", async () => {
    await renderLane();
    expect(blocks().map(block => block.textContent)).toEqual(["C", "Am"]);
    expect(blocks()[1].style.left).toBe("200px");
    expect(container.querySelector(".key-flag")?.textContent).toBe("C chords.mode.major");
  });

  it("moves a chord by dragging and commits one snapped upsert", async () => {
    const handlers = await renderLane();
    const block = blocks()[0];
    await act(async () => pointer("pointerdown", block, 50));
    await act(async () => pointer("pointermove", block, 160));
    expect(blocks()[0].style.left).toBe("100px");
    await act(async () => pointer("pointerup", block, 160));
    expect(handlers.onUpsertChord).toHaveBeenCalledTimes(1);
    expect(handlers.onUpsertChord.mock.calls[0][0]).toMatchObject({ id: "c", start: BAR, length: BAR });
  });

  it("resizes a chord from its right edge", async () => {
    const handlers = await renderLane();
    const block = blocks()[0];
    await act(async () => pointer("pointerdown", block, 97));
    await act(async () => pointer("pointermove", block, 197));
    await act(async () => pointer("pointerup", block, 197));
    expect(handlers.onUpsertChord.mock.calls[0][0]).toMatchObject({ id: "c", start: 0, length: 2 * BAR });
  });

  it("refuses a drag that would overlap the next chord", async () => {
    const handlers = await renderLane();
    const block = blocks()[0];
    await act(async () => pointer("pointerdown", block, 50));
    await act(async () => pointer("pointermove", block, 250));
    expect(blocks()[0].className).toContain("invalid");
    await act(async () => pointer("pointerup", block, 250));
    expect(handlers.onUpsertChord).not.toHaveBeenCalled();
  });

  it("does not commit when a chord is applied unchanged", async () => {
    const handlers = await renderLane();
    await act(async () => { blocks()[1].dispatchEvent(new MouseEvent("dblclick", { bubbles: true, clientX: 210, clientY: 10 })); });
    const apply = [...document.querySelectorAll<HTMLButtonElement>(".chord-picker-footer button")].find(button => button.classList.contains("primary"));
    expect(apply).toBeTruthy();
    await act(async () => { apply!.click(); });
    expect(handlers.onUpsertChord).not.toHaveBeenCalled();
    expect(document.querySelector(".chord-picker")).toBeNull();
  });

  it("adds a chord that fills the free part of the bar with a double click", async () => {
    const handlers = await renderLane();
    const row = container.querySelector(".chord-row")!;
    await act(async () => { row.dispatchEvent(new MouseEvent("dblclick", { bubbles: true, clientX: 105, clientY: 30 })); });
    const apply = [...document.querySelectorAll<HTMLButtonElement>(".chord-picker-footer button")].find(button => button.classList.contains("primary"))!;
    await act(async () => { apply.click(); });
    expect(handlers.onUpsertChord).toHaveBeenCalledTimes(1);
    expect(handlers.onUpsertChord.mock.calls[0][0]).toMatchObject({ start: BAR, length: BAR, symbol: { root: 0, quality: "major" } });
  });

  it("starts a mid-bar chord on the grid and stops it at the bar end", async () => {
    const handlers = await renderLane({ snapTick: tick => Math.round(tick / TICKS_PER_QUARTER) * TICKS_PER_QUARTER });
    const row = container.querySelector(".chord-row")!;
    // Bar 4 (300..400 px) has no chord after it: the third beat at 350 px must stop at the bar end.
    await act(async () => { row.dispatchEvent(new MouseEvent("dblclick", { bubbles: true, clientX: 350, clientY: 30 })); });
    const apply = [...document.querySelectorAll<HTMLButtonElement>(".chord-picker-footer button")].find(button => button.classList.contains("primary"))!;
    await act(async () => { apply.click(); });
    expect(handlers.onUpsertChord.mock.calls[0][0]).toMatchObject({ start: 3 * BAR + 2 * TICKS_PER_QUARTER, length: 2 * TICKS_PER_QUARTER });
  });

  it("deletes the selected chord with the Delete key", async () => {
    const handlers = await renderLane();
    await act(async () => {
      pointer("pointerdown", blocks()[1], 210);
      pointer("pointerup", blocks()[1], 210);
    });
    const lane = container.querySelector(".chord-lane")!;
    await act(async () => { lane.dispatchEvent(new KeyboardEvent("keydown", { key: "Delete", bubbles: true })); });
    expect(handlers.onDeleteChord).toHaveBeenCalledWith("am");
  });
});
