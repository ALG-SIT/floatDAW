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
  });

  it("renders cards in order with badges, arrows and no parameter sliders", () => {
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

  it("reorders with move buttons and disables them at the ends", () => {
    render();
    const lefts = container.querySelectorAll<HTMLButtonElement>(".device-move-left");
    const rights = container.querySelectorAll<HTMLButtonElement>(".device-move-right");
    expect(lefts[0].disabled).toBe(true);
    expect(rights[2].disabled).toBe(true);
    act(() => rights[0].click());
    expect(handlers.onReorder).toHaveBeenCalledTimes(1);
    const [order, moved] = handlers.onReorder.mock.calls[0];
    expect(order.map((item: EffectInstance) => item.id)).toEqual(["b", "a", "c"]);
    expect(moved.id).toBe("a");
  });

  it("disables chain mutations and editor opening while busy", () => {
    render({ busy: true });
    expect([...container.querySelectorAll<HTMLButtonElement>(".device-power, .device-card-actions button, .btn-open-plugin-editor")]
      .every(button => button.disabled)).toBe(true);
    act(() => {
      (container.querySelector(".device-remove") as HTMLButtonElement).click();
      (container.querySelector(".device-move-right") as HTMLButtonElement).click();
      (container.querySelector(".device-power") as HTMLButtonElement).click();
    });
    expect(handlers.onRemove).not.toHaveBeenCalled();
    expect(handlers.onReorder).not.toHaveBeenCalled();
    expect(handlers.onToggleEnabled).not.toHaveBeenCalled();
  });

  it("shows an empty hint and the add controls with no devices", () => {
    render({ effects: [] });
    expect(container.querySelector(".device-chain-empty")).toBeTruthy();
    expect(container.textContent).toContain("+ Add Effect");
  });
});
