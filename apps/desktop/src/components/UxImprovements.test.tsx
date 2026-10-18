// @vitest-environment jsdom

import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { formatMessage } from "../i18n";
import type { MessageKey } from "../locales/en";
import { CommandPalette, type PaletteCommand } from "./CommandPalette";
import { SHORTCUT_GROUPS, ShortcutsDialog, chordLabel, shortcutHint } from "./ShortcutsDialog";
import { TempoMapEditor } from "./TempoMapEditor";
import { useUndoNotice } from "../useUndoNotice";

// @ts-expect-error React act test environment flag
globalThis.IS_REACT_ACT_ENVIRONMENT = true;

const t = (key: MessageKey, vars?: Record<string, string | number>) => formatMessage("en", key, vars);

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

const typeInto = (input: HTMLInputElement, value: string) => {
  const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!;
  setter.call(input, value);
  input.dispatchEvent(new Event("input", { bubbles: true }));
};

describe("shortcut reference", () => {
  it("formats chords per platform", () => {
    expect(chordLabel({ primary: true, shift: true, keys: ["Z"] }, true)).toBe("⌘⇧Z");
    expect(chordLabel({ primary: true, shift: true, keys: ["Z"] }, false)).toBe("Ctrl+Shift+Z");
    expect(shortcutHint("save", false)).toBe("Ctrl+S");
    expect(shortcutHint("unknown", false)).toBeUndefined();
  });

  it("uses unique ids and translated labels for every entry", () => {
    const ids = SHORTCUT_GROUPS.flatMap(group => group.entries.map(entry => entry.id));
    expect(new Set(ids).size).toBe(ids.length);
    for (const group of SHORTCUT_GROUPS) {
      expect(t(group.title)).not.toBe(group.title);
      for (const entry of group.entries) expect(t(entry.label)).not.toBe(entry.label);
    }
  });

  it("filters by label or key and closes on Escape", async () => {
    const onClose = vi.fn();
    await act(async () => root.render(<ShortcutsDialog t={t} onClose={onClose} />));
    const rows = () => Array.from(container.querySelectorAll(".shortcut-row dt")).map(row => row.textContent);
    expect(rows()).toContain("Play / Stop");
    const search = container.querySelector<HTMLInputElement>("input[type=search]")!;
    await act(async () => typeInto(search, "loop"));
    expect(rows()).toEqual(["Toggle Loop"]);
    await act(async () => typeInto(search, "zzz-nothing"));
    expect(container.querySelector("[role=status]")?.textContent).toBe(t("palette.noMatches"));
    await act(async () => {
      container.querySelector('[role="dialog"]')!.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
    });
    expect(onClose).toHaveBeenCalled();
  });
});

describe("command palette search", () => {
  it("matches every term across label and keywords, shows shortcuts and skips disabled commands", async () => {
    const add = vi.fn();
    const undo = vi.fn();
    const commands: PaletteCommand[] = [
      { label: "MIDIトラックを追加", keywords: "Add MIDI track", icon: "instrument", meta: "Edit", action: add, shortcut: "Ctrl+T" },
      { label: "Undo", icon: "undo", meta: "Edit", action: undo, disabled: true },
    ];
    const onClose = vi.fn();
    await act(async () => root.render(<CommandPalette commands={commands} title="Commands" searchPlaceholder="Search"
      emptyMessage="None" clearLabel="Clear" escapeLabel="ESC" onClose={onClose} />));
    const input = container.querySelector<HTMLInputElement>("input")!;
    await act(async () => typeInto(input, "midi add"));
    const options = container.querySelectorAll('[role="option"]');
    expect(options).toHaveLength(1);
    expect(options[0].querySelector(".palette-shortcut")?.textContent).toBe("Ctrl+T");

    await act(async () => typeInto(input, "undo"));
    const disabled = container.querySelector<HTMLElement>('[role="option"]')!;
    expect(disabled.getAttribute("aria-disabled")).toBe("true");
    await act(async () => disabled.click());
    expect(undo).not.toHaveBeenCalled();
    expect(onClose).not.toHaveBeenCalled();
  });
});

describe("tempo map editor", () => {
  const changes = [{ id: "t0", start_beat: 0, start_sample: 0, bpm: 120, curve: "constant" as const }];

  it("adds a change inline, validates input and cancels with Escape", async () => {
    const onAdd = vi.fn();
    const prompt = vi.spyOn(window, "prompt");
    await act(async () => root.render(<TempoMapEditor changes={changes} busy={false} currentBpm={120} t={t}
      onAdd={onAdd} onSetBpm={vi.fn()} onMove={vi.fn()} onDelete={vi.fn()} />));
    const addButton = Array.from(container.querySelectorAll("button")).find(button => button.textContent === t("tempomap.addChange"))!;
    await act(async () => addButton.click());
    const [beat, bpm] = Array.from(container.querySelectorAll<HTMLInputElement>(".tempo-map-add input"));
    expect(beat.value).toBe("5");
    await act(async () => typeInto(bpm, "999"));
    await act(async () => container.querySelector("form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true })));
    expect(onAdd).not.toHaveBeenCalled();
    expect(container.querySelector('[role="alert"]')?.textContent).toBe(t("tempomap.invalid"));

    await act(async () => typeInto(bpm, "96"));
    await act(async () => typeInto(beat, "0.5"));
    await act(async () => container.querySelector("form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true })));
    expect(onAdd).not.toHaveBeenCalled();
    expect(container.querySelector('[role="alert"]')?.textContent).toBe(t("tempomap.invalid"));

    await act(async () => typeInto(beat, "5"));
    await act(async () => container.querySelector("form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true })));
    expect(onAdd).toHaveBeenCalledWith(16, 96);
    expect(container.querySelector(".tempo-map-add")).toBeNull();

    await act(async () => Array.from(container.querySelectorAll("button")).find(button => button.textContent === t("tempomap.addChange"))!.click());
    await act(async () => {
      container.querySelector(".tempo-map-add")!.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
    });
    expect(container.querySelector(".tempo-map-add")).toBeNull();
    expect(prompt).not.toHaveBeenCalled();
  });
});

describe("tempo map precision", () => {
  it("prefills and resubmits off-grid positions at full BeatTick precision", async () => {
    const onMove = vi.fn();
    const changes = [
      { id: "t0", start_beat: 0, start_sample: 0, bpm: 120, curve: "constant" as const },
      { id: "t1", start_beat: 4.125 * 960_000, start_sample: 0, bpm: 96, curve: "constant" as const },
    ];
    await act(async () => root.render(<TempoMapEditor changes={changes} busy={false} currentBpm={120} t={t}
      onAdd={vi.fn()} onSetBpm={vi.fn()} onMove={onMove} onDelete={vi.fn()} />));
    await act(async () => Array.from(container.querySelectorAll("button")).find(button => button.textContent === t("tempomap.move"))!.click());
    const input = container.querySelector<HTMLInputElement>(".tempo-map-entry.editing input")!;
    expect(Number(input.value)).toBeCloseTo(2.03125, 8);
    expect(input.step).toBe("any");
    expect(input.checkValidity()).toBe(true);
    await act(async () => container.querySelector("form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true })));
    expect(onMove).toHaveBeenCalledWith("t1", 4.125);
  });

});

describe("undo notice", () => {
  function Harness({ revision, onState }: { revision: number; onState: (state: ReturnType<typeof useUndoNotice>) => void }) {
    const state = useUndoNotice(revision);
    onState(state);
    return null;
  }

  it("stays actionable only while the deletion is the latest revision", async () => {
    let state!: ReturnType<typeof useUndoNotice>;
    const render = (revision: number) => act(async () => root.render(<Harness revision={revision} onState={next => { state = next; }} />));
    await render(5);
    await act(async () => state.show("Deleted 1 clip"));
    expect(state.notice?.revision).toBe(5);
    expect(state.canUndo).toBe(true);
    // Another edit (or Undo from elsewhere) moves the revision: the notice must not undo it.
    await render(6);
    expect(state.notice).toBeNull();
    expect(state.canUndo).toBe(false);
  });

  it("dismisses itself after the timeout", async () => {
    vi.useFakeTimers();
    try {
      let state!: ReturnType<typeof useUndoNotice>;
      await act(async () => root.render(<Harness revision={1} onState={next => { state = next; }} />));
      await act(async () => state.show("Deleted track"));
      await act(async () => { vi.advanceTimersByTime(8000); });
      expect(state.notice).toBeNull();
    } finally {
      vi.useRealTimers();
    }
  });
});
