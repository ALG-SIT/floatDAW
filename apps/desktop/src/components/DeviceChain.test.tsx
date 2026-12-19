// @vitest-environment jsdom

import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import DeviceChain, { type DeviceChainProps } from "./DeviceChain";
import { I18nProvider } from "../i18n";
import type { EffectInstance } from "../types";

// @ts-expect-error IS_REACT_ACT_ENVIRONMENT is standard for React 18/19
globalThis.IS_REACT_ACT_ENVIRONMENT = true;

function effect(id: string, pluginId: string, backend: EffectInstance["plugin_id"]["backend"] = "built_in", enabled = true): EffectInstance {
  return {
    id,
    plugin_id: { backend, id: pluginId },
    stable_slot_id: `slot-${id}`,
    params: {},
    state_ref: null,
    latency_samples: 0,
    enabled,
  };
}

describe("DeviceChain", () => {
  let container: HTMLDivElement;
  let root: ReturnType<typeof createRoot>;
  const effects = [effect("a", "float.synth"), effect("b", "float.eq"), effect("c", "Reverb", "vst3", false)];
  const handlers = {
    onOpenEditor: vi.fn(),
    onToggleEnabled: vi.fn(),
    onRemove: vi.fn(),
    onReorder: vi.fn(),
  };
  const originalElementFromPoint = document.elementFromPoint;

  function render(overrides: Partial<DeviceChainProps> = {}) {
    act(() => {
      root.render(
        <I18nProvider initialLanguage="en">
          <DeviceChain
            effects={effects}
            openingEditorId={null}
            getDisplayName={(item) => `Name ${item.id}`}
            isInstrument={(item) => item.id === "a"}
            addControls={<button type="button">+ Add Effect</button>}
            {...handlers}
            {...overrides}
          />
        </I18nProvider>,
      );
    });
  }

  beforeEach(() => {
    Object.values(handlers).forEach((fn) => fn.mockReset());
    container = document.createElement("div");
    document.body.appendChild(container);
    root = createRoot(container);
  });

  afterEach(() => {
    act(() => root.unmount());
    container.remove();
    Object.defineProperty(document, "elementFromPoint", { configurable: true, value: originalElementFromPoint });
  });

  it("renders cards in signal order with badges and no parameter sliders", () => {
    render();
    const cards = container.querySelectorAll("article.device-card");
    expect(cards).toHaveLength(3);
    expect(cards[0].textContent).toContain("Name a");
    expect(cards[0].textContent).toContain("Instrument");
    expect(cards[1].textContent).toContain("Effect");
    expect(cards[2].textContent).toContain("VST3");
    expect(container.querySelectorAll(".device-chain-arrow")).toHaveLength(2);
    expect(container.querySelector('input[type="range"]')).toBeNull();
    expect(container.textContent).toContain("+ Add Effect");
  });

  it("renders compact insert rows with a single editor action and a remove control", () => {
    render({ compact: true });
    const cards = [...container.querySelectorAll<HTMLElement>("article.device-card")];
    expect(cards).toHaveLength(3);
    expect(cards.every(card => card.classList.contains("device-card-compact"))).toBe(true);
    expect(cards[0].querySelector(".device-card-name")).toBeNull();
    expect(cards[0].querySelector(".device-card-hint")).toBeNull();
    expect(cards[0].querySelector(".device-card-compact-editor")?.getAttribute("aria-label")).toBe("Open editor for Name a");
    expect(cards[0].querySelector(".device-card-compact-editor")?.textContent).toBe("Name a");
    expect(cards[0].querySelector(".device-power")).toBeTruthy();
    expect(cards[0].querySelector(".device-remove")).toBeTruthy();
    expect(cards[0].querySelector(".device-move-left, .device-move-right")).toBeNull();
    expect(cards[0].getAttribute("aria-keyshortcuts")).toBe("Alt+ArrowUp Alt+ArrowDown");
  });

  it("opens the editor via button and double click, but not when double clicking a button", () => {
    render();
    const open = container.querySelector('button[aria-label="Open editor for Name b"]') as HTMLButtonElement;
    act(() => open.click());
    expect(handlers.onOpenEditor).toHaveBeenCalledWith(effects[1]);
    handlers.onOpenEditor.mockClear();
    const card = container.querySelectorAll("article.device-card")[2];
    act(() => {
      card.dispatchEvent(new MouseEvent("dblclick", { bubbles: true }));
    });
    expect(handlers.onOpenEditor).toHaveBeenCalledWith(effects[2]);
    handlers.onOpenEditor.mockClear();
    act(() => {
      open.dispatchEvent(new MouseEvent("dblclick", { bubbles: true }));
    });
    expect(handlers.onOpenEditor).not.toHaveBeenCalled();
  });

  it("toggles bypass with the header power button and removes", () => {
    render();
    const power = container.querySelector('button[aria-label="Toggle bypass for Name a"]') as HTMLButtonElement;
    expect(power.classList.contains("device-power")).toBe(true);
    expect(power.closest(".device-card-top")).toBeTruthy();
    expect(power.textContent).toBe("");
    act(() => power.click());
    expect(handlers.onToggleEnabled).toHaveBeenCalledWith(effects[0]);
    act(() => (container.querySelector('button[aria-label="Remove Name b"]') as HTMLButtonElement).click());
    expect(handlers.onRemove).toHaveBeenCalledWith(effects[1]);
  });

  it("reorders from the focused card with Alt+ArrowDown", () => {
    render();
    const first = container.querySelectorAll<HTMLElement>("article.device-card")[0];
    act(() => {
      first.focus();
      first.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowDown", altKey: true, bubbles: true, cancelable: true }));
    });
    expect(handlers.onReorder).toHaveBeenCalledTimes(1);
    const [order, moved] = handlers.onReorder.mock.calls[0];
    expect(order.map((item: EffectInstance) => item.id)).toEqual(["b", "a", "c"]);
    expect(moved.id).toBe("a");
  });

  it("reorders by pointer drop and marks the destination", () => {
    render();
    const cards = container.querySelectorAll<HTMLElement>("article.device-card");
    const rows = container.querySelectorAll<HTMLElement>("[data-pointer-reorder-index]");
    const editor = cards[0]!.querySelector(".btn-open-plugin-editor")!;
    Object.defineProperty(document, "elementFromPoint", { configurable: true, value: () => rows[2] });
    const pointer = (type: string, x: number) => {
      const event = new Event(type, { bubbles: true, cancelable: true });
      Object.defineProperties(event, { pointerId: { value: 1 }, clientX: { value: x }, clientY: { value: 0 }, isPrimary: { value: true }, button: { value: 0 } });
      return event;
    };
    act(() => editor.dispatchEvent(pointer("pointerdown", 0)));
    act(() => container.querySelector(".device-chain-effects")!.dispatchEvent(pointer("pointermove", 5)));
    expect(cards[2]!.classList.contains("drop-target")).toBe(true);
    act(() => container.querySelector(".device-chain-effects")!.dispatchEvent(pointer("pointerup", 5)));
    expect(handlers.onReorder).toHaveBeenCalledTimes(1);
    const [order, moved] = handlers.onReorder.mock.calls[0];
    expect(order.map((item: EffectInstance) => item.id)).toEqual(["b", "c", "a"]);
    expect(moved.id).toBe("a");
  });

  it("cancels a pointer reorder when the source chain changes", () => {
    render();
    const editor = container.querySelector(".btn-open-plugin-editor")!;
    const pointer = (type: string) => {
      const event = new Event(type, { bubbles: true, cancelable: true });
      Object.defineProperties(event, { pointerId: { value: 1 }, clientX: { value: type === "pointermove" ? 5 : 0 }, clientY: { value: 0 }, isPrimary: { value: true }, button: { value: 0 } });
      return event;
    };
    act(() => editor.dispatchEvent(pointer("pointerdown")));
    act(() => container.querySelector(".device-chain-effects")!.dispatchEvent(pointer("pointermove")));
    const newEffects = effects.map(item => ({ ...item }));
    render({ effects: newEffects });
    act(() => container.querySelector(".device-chain-effects")!.dispatchEvent(pointer("pointerup")));
    expect(handlers.onReorder).not.toHaveBeenCalled();
  });

  it("disables chain mutations and editor opening while busy", () => {
    render({ busy: true });
    expect([...container.querySelectorAll<HTMLButtonElement>(".device-power, .device-card-actions button, .btn-open-plugin-editor")]
      .every(button => button.disabled)).toBe(true);
    expect([...container.querySelectorAll<HTMLElement>("article.device-card")].every(card => !card.draggable)).toBe(true);
    act(() => {
      (container.querySelector(".device-remove") as HTMLButtonElement).click();
      (container.querySelector(".device-power") as HTMLButtonElement).click();
    });
    expect(handlers.onRemove).not.toHaveBeenCalled();
    expect(handlers.onReorder).not.toHaveBeenCalled();
    expect(handlers.onToggleEnabled).not.toHaveBeenCalled();
  });

  it("shows the add controls without an empty hint when there are no devices", () => {
    render({ effects: [] });
    expect(container.querySelector(".device-chain-empty")).toBeNull();
    expect(container.textContent).toContain("+ Add Effect");
  });

  it("separates compact instruments from effects and reorders effects without moving instrument slots", () => {
    render({ compact: true, showInstrumentSection: true, instrumentControls: <button>+ Add Instrument</button> });
    const groups = container.querySelectorAll(".plugin-insert-group");
    expect(groups).toHaveLength(2);
    expect(groups[0]!.textContent).toContain("Instrument");
    expect(groups[1]!.textContent).toContain("Effect");
    const effectRows = groups[1]!.querySelectorAll<HTMLElement>("[data-pointer-reorder-index]");
    const editor = effectRows[0]!.querySelector(".plugin-insert-name")!;
    Object.defineProperty(document, "elementFromPoint", { configurable: true, value: () => effectRows[1] });
    const pointer = (type: string, x: number) => {
      const event = new Event(type, { bubbles: true, cancelable: true });
      Object.defineProperties(event, { pointerId: { value: 7 }, clientX: { value: x }, clientY: { value: 0 }, isPrimary: { value: true }, button: { value: 0 } });
      return event;
    };
    act(() => editor.dispatchEvent(pointer("pointerdown", 0)));
    act(() => groups[1]!.querySelector(".plugin-insert-list")!.dispatchEvent(pointer("pointermove", 5)));
    act(() => groups[1]!.querySelector(".plugin-insert-list")!.dispatchEvent(pointer("pointerup", 5)));
    expect(handlers.onReorder).toHaveBeenCalledTimes(1);
    const [order] = handlers.onReorder.mock.calls[0];
    expect(order.map((item: EffectInstance) => item.id)).toEqual(["a", "c", "b"]);
  });

  it("isolates unknown roles from ordering and preserves their slot when known effects move", () => {
    const unknown = effect("unknown", "vendor.unregistered", "vst3");
    const mixed = [effects[0]!, effects[1]!, unknown, effects[2]!];
    render({
      compact: true,
      effects: mixed,
      showInstrumentSection: true,
      instrumentControls: <button type="button">+I</button>,
      isRoleKnown: (item) => item.id !== "unknown",
    });
    const groups = container.querySelectorAll(".plugin-insert-group");
    const unknownGroup = container.querySelector(".device-chain-unknown");
    expect(unknownGroup?.getAttribute("aria-label")).toBe("Unconfirmed");
    expect(unknownGroup?.textContent).toContain("Name unknown");
    expect(container.querySelector(".device-chain-instruments .plugin-insert-group-header")?.textContent).not.toContain("+I");
    const unknownRow = unknownGroup?.querySelector<HTMLElement>("[role=listitem]");
    expect(unknownRow?.hasAttribute("data-pointer-reorder-index")).toBe(false);
    expect(unknownRow?.getAttribute("aria-keyshortcuts")).toBeNull();
    const effectRows = groups[2]!.querySelectorAll<HTMLElement>("[data-pointer-reorder-index]");
    Object.defineProperty(document, "elementFromPoint", { configurable: true, value: () => effectRows[1] });
    const pointer = (type: string, x: number) => {
      const event = new Event(type, { bubbles: true, cancelable: true });
      Object.defineProperties(event, { pointerId: { value: 9 }, clientX: { value: x }, clientY: { value: 0 }, isPrimary: { value: true }, button: { value: 0 } });
      return event;
    };
    act(() => effectRows[0]!.querySelector(".plugin-insert-name")!.dispatchEvent(pointer("pointerdown", 0)));
    act(() => groups[2]!.querySelector(".plugin-insert-list")!.dispatchEvent(pointer("pointermove", 5)));
    act(() => groups[2]!.querySelector(".plugin-insert-list")!.dispatchEvent(pointer("pointerup", 5)));
    expect(handlers.onReorder).toHaveBeenCalledTimes(1);
    const [order, moved] = handlers.onReorder.mock.calls[0];
    expect(order.map((item: EffectInstance) => item.id)).toEqual(["a", "c", "unknown", "b"]);
    expect(moved.id).toBe("b");
  });

  it("omits the compact empty hint when the chain is empty", () => {
    render({ effects: [], compact: true });
    expect(container.querySelectorAll(".device-chain-empty")).toHaveLength(0);
  });
});
