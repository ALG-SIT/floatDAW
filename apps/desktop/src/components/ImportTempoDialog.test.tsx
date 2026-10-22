// @vitest-environment jsdom

import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { ImportTempoDialog, type ImportTempoDecision } from "./ImportTempoDialog";
import type { TempoChoice } from "../fileImport";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const choices: TempoChoice[] = [
  { path: "/in/loop.wav", fileName: "loop.wav", offer: { bpm: 128, numerator: 3, denominator: 4, later_tempo_changes: 0, later_meter_changes: 0, source: "acid_chunk", matches_project: false } },
  { path: "/in/song.mid", fileName: "song.mid", offer: { bpm: 90, numerator: null, denominator: null, later_tempo_changes: 2, later_meter_changes: 1, source: "midi_file", matches_project: false } },
];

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

function render(onDecide: (decision: ImportTempoDecision) => void) {
  act(() => root.render(<ImportTempoDialog choices={choices} projectBpm={120} onDecide={onDecide} />));
}

function button(name: string): HTMLButtonElement {
  const found = [...container.querySelectorAll("button")].find((element) => element.textContent === name);
  if (!found) throw new Error(`button ${name} not found`);
  return found;
}

describe("ImportTempoDialog", () => {
  it("lists each offer with its meter, source and later changes", () => {
    render(() => {});
    const text = container.textContent ?? "";
    expect(text).toContain("120 BPM");
    expect(text).toContain("128 BPM · 3/4");
    expect(text).toContain("loop.wav · ACID loop tempo");
    expect(text).toContain("song.mid · MIDI tempo map · later changes: 3");
    expect(container.querySelector('[role="dialog"]')?.getAttribute("aria-modal")).toBe("true");
  });

  it("adopts the selected offer, keeps the project tempo, or cancels", () => {
    const onDecide = vi.fn();
    render(onDecide);
    act(() => button("Use this tempo").click());
    expect(onDecide).toHaveBeenLastCalledWith({ kind: "adopt", choice: choices[0] });

    const radios = container.querySelectorAll<HTMLInputElement>('input[type="radio"]');
    act(() => radios[1].click());
    act(() => button("Use this tempo").click());
    expect(onDecide).toHaveBeenLastCalledWith({ kind: "adopt", choice: choices[1] });

    act(() => button("Keep project tempo").click());
    expect(onDecide).toHaveBeenLastCalledWith({ kind: "keep" });

    const dialog = container.querySelector<HTMLElement>('[role="dialog"]')!;
    act(() => dialog.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true })));
    expect(onDecide).toHaveBeenLastCalledWith({ kind: "cancel" });
  });
});
