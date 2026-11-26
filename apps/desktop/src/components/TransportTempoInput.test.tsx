// @vitest-environment jsdom

import React, { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { TempoChange } from "../types";
import { tempoAtSample, tempoEditCommandAtSample, TransportTempoInput } from "./TransportTempoInput";

// @ts-expect-error React act support is enabled by the jsdom test environment.
globalThis.IS_REACT_ACT_ENVIRONMENT = true;

const changes: TempoChange[] = [
  { id: "origin", start_beat: 0, start_sample: 0, bpm: 120, curve: "constant" },
  { id: "change-1", start_beat: 960_000, start_sample: 24_000, bpm: 90, curve: "constant" },
  { id: "change-2", start_beat: 2_880_000, start_sample: 88_000, bpm: 140, curve: "constant" },
];

function typeInput(input: HTMLInputElement, value: string) {
  Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, value);
  input.dispatchEvent(new Event("input", { bubbles: true }));
  input.dispatchEvent(new Event("change", { bubbles: true }));
}

describe("tempoAtSample", () => {
  it("uses the tempo segment anchored at or before the playhead sample", () => {
    expect(tempoAtSample(100, changes, 23_999)).toMatchObject({ bpm: 120, segment: { id: "origin" } });
    expect(tempoAtSample(100, changes, 24_000)).toMatchObject({ bpm: 90, segment: { id: "change-1" } });
    expect(tempoAtSample(100, changes, 88_000)).toMatchObject({ bpm: 140, segment: { id: "change-2" } });
  });

  it("falls back to the project tempo when no segment applies", () => {
    expect(tempoAtSample(100, [changes[1]], 0)).toEqual({ bpm: 100, segment: null });
  });

  it("uses the project tempo command at the origin and the owning segment command later", () => {
    expect(tempoEditCommandAtSample(120, changes, 100, 130)).toEqual({
      kind: "set_tempo", payload: { bpm: 130, at: null },
    });
    expect(tempoEditCommandAtSample(120, changes, 24_001, 130)).toEqual({
      kind: "set_tempo_change_bpm", payload: { id: "change-1", bpm: 130 },
    });
  });
});

describe("TransportTempoInput", () => {
  let container: HTMLDivElement | null = null;
  let root: ReturnType<typeof createRoot> | null = null;

  afterEach(async () => {
    if (root) await act(async () => root!.unmount());
    root = null;
    container?.remove();
    container = null;
  });

  const renderInput = async (
    props: Partial<React.ComponentProps<typeof TransportTempoInput>> = {},
  ) => {
    const onCommit = props.onCommit ?? vi.fn();
    const nextProps = {
      tempoBpm: 120,
      tempoChanges: changes,
      playheadSample: 0,
      label: "Tempo",
      onCommit,
      ...props,
    };
    if (!root) {
      container = document.createElement("div");
      document.body.appendChild(container);
      root = createRoot(container);
    }
    await act(async () => root!.render(<TransportTempoInput {...nextProps} />));
    return { input: container!.querySelector("input")!, onCommit };
  };

  it("opens direct editing by double click, not single focus", async () => {
    const { input } = await renderInput();
    await act(async () => input.focus());
    expect(input.readOnly).toBe(true);
    await act(async () => input.dispatchEvent(new MouseEvent("dblclick", { bubbles: true })));
    expect(input.readOnly).toBe(false);
    expect(input.selectionStart).toBe(0);
    expect(input.selectionEnd).toBe(3);
  });

  it("previews a vertical drag and commits once to the segment at pointer down", async () => {
    const onCommit = vi.fn();
    const { input } = await renderInput({ playheadSample: 30_000, onCommit });
    input.setPointerCapture = vi.fn();
    const pointer = (type: string, clientY: number) => act(async () => input.dispatchEvent(
      new PointerEvent(type, { bubbles: true, pointerId: 1, button: 0, clientY }),
    ));
    await pointer("pointerdown", 100);
    await renderInput({ playheadSample: 90_000, onCommit });
    await pointer("pointermove", 90);
    expect(input.value).toBe("95");
    expect(onCommit).not.toHaveBeenCalled();
    await pointer("pointerup", 90);
    expect(onCommit).toHaveBeenCalledExactlyOnceWith({ kind: "set_tempo_change_bpm", payload: { id: "change-1", bpm: 95 } });
  });

  const beginEdit = (input: HTMLInputElement) => act(async () => {
    input.focus();
    input.dispatchEvent(new KeyboardEvent("keydown", { key: "F2", bubbles: true }));
  });

  it("keeps the focused draft while the playhead crosses a tempo change and emits no command when unchanged", async () => {
    const { input, onCommit } = await renderInput();
    await beginEdit(input);
    expect(input.value).toBe("120");

    await renderInput({ playheadSample: 30_000 });
    expect(input.value).toBe("120");
    expect(input.ownerDocument.activeElement).toBe(input);

    await act(async () => input.blur());
    expect(onCommit).not.toHaveBeenCalled();
    expect(input.value).toBe("90");
  });

  it("commits to the segment active on focus even if focus moves after the playhead crosses another change", async () => {
    const onCommit = vi.fn();
    const { input } = await renderInput({ playheadSample: 30_000, onCommit });
    await beginEdit(input);
    await act(async () => {
      typeInput(input, "105");
    });
    await renderInput({ playheadSample: 90_000, onCommit });
    expect(input.value).toBe("105");
    await act(async () => input.blur());
    expect(onCommit).toHaveBeenCalledWith({
      kind: "set_tempo_change_bpm", payload: { id: "change-1", bpm: 105 },
    });
  });

  it("restores the authoritative tempo when a commit is synchronously refused", async () => {
    const onCommit = vi.fn(() => false);
    const { input } = await renderInput({ onCommit });
    await beginEdit(input);
    await act(async () => typeInput(input, "130"));
    await act(async () => input.blur());
    expect(onCommit).toHaveBeenCalledWith({ kind: "set_tempo", payload: { bpm: 130, at: null } });
    expect(input.value).toBe("120");
  });

  it.each(["refused", "rejected"] as const)("uses the latest authoritative tempo when an async commit is %s", async (outcome) => {
    let settle!: (applied: boolean) => void;
    let reject!: (reason: Error) => void;
    const pending = new Promise<boolean>((resolve, rejectPromise) => {
      settle = resolve;
      reject = rejectPromise;
    });
    const onCommit = vi.fn(() => pending);
    const { input } = await renderInput({ onCommit });
    await beginEdit(input);
    await act(async () => typeInput(input, "130"));
    await act(async () => input.blur());
    await renderInput({ playheadSample: 30_000, onCommit });
    expect(input.value).toBe("90");
    await act(async () => {
      if (outcome === "refused") settle(false);
      else reject(new Error("commit failed"));
    });
    expect(input.value).toBe("90");
  });

  it.each(["draft", "commit", "cancel"] as const)("does not let an old refusal overwrite a newer %s", async (nextEdit) => {
    let settle!: (applied: boolean) => void;
    const pending = new Promise<boolean>((resolve) => { settle = resolve; });
    const onCommit = vi.fn<React.ComponentProps<typeof TransportTempoInput>["onCommit"]>()
      .mockReturnValueOnce(pending).mockReturnValue(true);
    const { input } = await renderInput({ onCommit });
    await beginEdit(input);
    await act(async () => typeInput(input, "130"));
    await act(async () => input.blur());
    await beginEdit(input);
    await act(async () => typeInput(input, "150"));
    if (nextEdit === "commit") await act(async () => input.blur());
    if (nextEdit === "cancel") {
      await renderInput({ playheadSample: 30_000, onCommit });
      await act(async () => input.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true })));
    }
    await act(async () => settle(false));
    expect(input.value).toBe(nextEdit === "cancel" ? "90" : "150");
  });

  it("keeps an accepted edit visible until authoritative tempo changes", async () => {
    const onCommit = vi.fn(() => Promise.resolve(true));
    const { input } = await renderInput({ onCommit });
    await beginEdit(input);
    await act(async () => typeInput(input, "130"));
    await act(async () => input.blur());
    expect(input.value).toBe("130");
    await renderInput({ playheadSample: 30_000, onCommit });
    expect(input.value).toBe("90");
  });

  it("cancels on Escape without committing", async () => {
    const onCommit = vi.fn();
    const { input } = await renderInput({ onCommit });
    await beginEdit(input);
    await act(async () => {
      typeInput(input, "130");
      input.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
    });
    expect(onCommit).not.toHaveBeenCalled();
    expect(input.value).toBe("120");
  });
});
