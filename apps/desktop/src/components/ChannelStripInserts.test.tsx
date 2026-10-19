// @vitest-environment jsdom

import React, { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { ChannelStripInserts, ChannelStripInsertsProps } from "./ChannelStripInserts";
import { I18nProvider } from "../i18n";
import type { EffectInstance, TrackDetail } from "../types";

// Configure React 19 act environment
// @ts-expect-error IS_REACT_ACT_ENVIRONMENT is standard for React 18/19
globalThis.IS_REACT_ACT_ENVIRONMENT = true;

describe("ChannelStripInserts", () => {
  let container: HTMLDivElement;
  let root: ReturnType<typeof createRoot>;

  const mockTrack: TrackDetail = {
    track_id: "track-1",
    name: "Audio 1",
    kind: "audio",
    gain_db: 0,
    pan: 0,
    mute: false,
    solo: false,
    effects: [],
    plugin_health: [],
    automation: [],
    clips: [],
  };

  const effect1: EffectInstance = {
    id: "eff-1",
    plugin_id: { backend: "au", id: "Apple: AUMatrixReverb" },
    stable_slot_id: "slot-1",
    state_ref: null,
    latency_samples: 0,
    enabled: true,
    params: {},
  };

  const effect2: EffectInstance = {
    id: "eff-2",
    plugin_id: { backend: "vst3", id: "FabFilter: Pro-Q 3" },
    stable_slot_id: "slot-2",
    state_ref: null,
    latency_samples: 64,
    enabled: false,
    params: {},
  };

  const catalogEffect = {
    id: "builtin:float.reverb",
    backend: "builtin" as const,
    name: "Float Reverb",
    role: "effect" as const,
    available: true,
    enabled: true,
    bundle_path: null,
  };

  beforeEach(() => {
    container = document.createElement("div");
    document.body.appendChild(container);
    root = createRoot(container);
  });

  afterEach(async () => {
    await act(async () => {
      root.unmount();
    });
    container.remove();
  });

  async function renderComponent(props: Partial<ChannelStripInsertsProps> = {}) {
    const defaultProps: ChannelStripInsertsProps = {
      track: mockTrack,
      busy: false,
      getEffectDisplayName: (eff) => eff.id === "eff-1" ? "AUMatrixReverb" : "Pro-Q 3",
      openingPluginEditorId: null,
      catalog: [],
      builtinEffects: [],
      builtinInstruments: [],
      effectBrowserOpen: false,
      onSetEffectBrowserOpen: vi.fn(),
      onInsertPlugin: vi.fn(),
      onOpenEditor: vi.fn(),
      onToggleBypass: vi.fn(),
      onAddEffect: vi.fn(),
      onRemoveEffect: vi.fn(),
      onReorderEffects: vi.fn(),
      isInstrument: () => false,
      ...props,
    };

    await act(async () => {
      root.render(
        <I18nProvider>
          <ChannelStripInserts {...defaultProps} />
        </I18nProvider>
      );
    });

    return defaultProps;
  }

  it("renders empty slot when track has no effects, and calls onAddEffect when clicked", async () => {
    const onAddEffect = vi.fn();
    await renderComponent({ track: { ...mockTrack, effects: [] }, onAddEffect });

    const emptySlot = container.querySelector(".insert-slot.empty") as HTMLButtonElement | null;
    expect(emptySlot).not.toBeNull();
    expect(emptySlot?.textContent).toContain("Empty slot");

    await act(async () => {
      emptySlot?.click();
    });
    expect(onAddEffect).toHaveBeenCalledWith("track-1");
  });

  it("calls onAddEffect when '+' button in header is clicked", async () => {
    const onAddEffect = vi.fn();
    await renderComponent({ onAddEffect });

    const addBtn = container.querySelector(".inserts-add-btn") as HTMLButtonElement | null;
    expect(addBtn).not.toBeNull();

    await act(async () => {
      addBtn?.click();
    });
    expect(onAddEffect).toHaveBeenCalledWith("track-1");
  });

  it("gives the instrument picker an accessible name and disables it while busy", async () => {
    await renderComponent({ track: { ...mockTrack, kind: "midi" }, busy: true });
    const picker = container.querySelector('button[aria-label="Instrument browser"]') as HTMLButtonElement | null;
    expect(picker).not.toBeNull();
    expect(picker?.disabled).toBe(true);
  });

  it("renders list of effects with correct active/bypassed states", async () => {
    const trackWithEffects: TrackDetail = {
      ...mockTrack,
      effects: [effect1, effect2],
    };

    await renderComponent({ track: trackWithEffects });

    const slots = container.querySelectorAll(".insert-slot");
    expect(slots.length).toBe(2);

    // First effect: enabled
    expect(slots[0].classList.contains("bypassed")).toBe(false);
    expect(slots[0].querySelector(".insert-name")?.textContent).toBe("AUMatrixReverb");
    expect(slots[0].querySelector(".insert-bypass-toggle")?.getAttribute("aria-pressed")).toBe("true");

    // Second effect: disabled (bypassed)
    expect(slots[1].classList.contains("bypassed")).toBe(true);
    expect(slots[1].querySelector(".insert-name")?.textContent).toBe("Pro-Q 3");
    expect(slots[1].querySelector(".insert-bypass-toggle")?.getAttribute("aria-pressed")).toBe("false");
  });

  it("calls onToggleBypass when bypass toggle button is clicked", async () => {
    const onToggleBypass = vi.fn();
    const onOpenEditor = vi.fn();
    const trackWithEffects: TrackDetail = {
      ...mockTrack,
      effects: [effect1],
    };

    await renderComponent({ track: trackWithEffects, onToggleBypass, onOpenEditor });

    const bypassBtn = container.querySelector(".insert-bypass-toggle") as HTMLButtonElement | null;
    expect(bypassBtn).not.toBeNull();

    await act(async () => {
      bypassBtn?.click();
    });

    expect(onToggleBypass).toHaveBeenCalledWith(trackWithEffects, effect1);
    // Ensure click on bypass button does not bubble up to opening editor
    expect(onOpenEditor).not.toHaveBeenCalled();
  });

  it("calls onOpenEditor when insert slot is clicked", async () => {
    const onOpenEditor = vi.fn();
    const trackWithEffects: TrackDetail = {
      ...mockTrack,
      effects: [effect1],
    };

    await renderComponent({ track: trackWithEffects, onOpenEditor });

    const slot = container.querySelector("button.insert-name") as HTMLButtonElement | null;
    expect(slot).not.toBeNull();

    await act(async () => {
      slot?.click();
    });

    expect(onOpenEditor).toHaveBeenCalledWith("track-1", "eff-1");
  });

  it("reorders and removes effects using this strip's track", async () => {
    const trackWithEffects: TrackDetail = { ...mockTrack, effects: [effect1, effect2] };
    const onReorderEffects = vi.fn();
    const onRemoveEffect = vi.fn();
    await renderComponent({ track: trackWithEffects, onReorderEffects, onRemoveEffect });

    const moveLater = container.querySelector(".insert-move-later") as HTMLButtonElement;
    const removeFirst = container.querySelector(".insert-remove") as HTMLButtonElement;
    await act(async () => {
      moveLater.click();
      removeFirst.click();
    });

    expect(onReorderEffects).toHaveBeenCalledWith(trackWithEffects, [effect2, effect1], effect1);
    expect(onRemoveEffect).toHaveBeenCalledWith(trackWithEffects, effect1);
  });

  it("disables all chain mutations while the project is busy", async () => {
    const trackWithEffects: TrackDetail = { ...mockTrack, effects: [effect1, effect2] };
    const onRemoveEffect = vi.fn();
    const onReorderEffects = vi.fn();
    await renderComponent({ track: trackWithEffects, busy: true, onRemoveEffect, onReorderEffects });

    expect((container.querySelector(".inserts-add-btn") as HTMLButtonElement).disabled).toBe(true);
    expect((container.querySelector(".insert-bypass-toggle") as HTMLButtonElement).disabled).toBe(true);
    expect((container.querySelector(".insert-move-later") as HTMLButtonElement).disabled).toBe(true);
    expect((container.querySelector(".insert-remove") as HTMLButtonElement).disabled).toBe(true);
    await act(async () => {
      (container.querySelector(".insert-remove") as HTMLButtonElement).click();
      (container.querySelector(".insert-move-later") as HTMLButtonElement).click();
    });
    expect(onRemoveEffect).not.toHaveBeenCalled();
    expect(onReorderEffects).not.toHaveBeenCalled();
  });

  it("opens the plugin catalog from this strip", async () => {
    const onInsertPlugin = vi.fn();
    const onSetEffectBrowserOpen = vi.fn();
    await renderComponent({
      track: { ...mockTrack, effects: [effect1] },
      effectBrowserOpen: true,
      builtinEffects: [{ plugin: catalogEffect, description: "Built-in test effect" }],
      onInsertPlugin,
      onSetEffectBrowserOpen,
    });

    expect(container.querySelector(".inserts-add-btn")?.getAttribute("aria-expanded")).toBe("true");
    const pluginButton = document.body.querySelector(".plugin-catalog-browser button") as HTMLButtonElement | null;
    expect(pluginButton?.textContent).toContain("Float Reverb");
    await act(async () => pluginButton?.click());
    expect(onInsertPlugin).toHaveBeenCalledWith("track-1", catalogEffect);
    expect(onSetEffectBrowserOpen).toHaveBeenCalledWith(false);
  });

  it("keeps an open catalog query while a command temporarily makes the project busy", async () => {
    const props = {
      track: { ...mockTrack, effects: [effect1] },
      effectBrowserOpen: true,
      builtinEffects: [{ plugin: catalogEffect, description: "Built-in test effect" }],
    };
    await renderComponent(props);
    const search = document.body.querySelector<HTMLInputElement>(".plugin-browser-search")!;
    await act(async () => {
      const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")?.set;
      setter?.call(search, "reverb");
      search.dispatchEvent(new Event("input", { bubbles: true }));
    });
    await renderComponent({ ...props, busy: true });

    const retainedSearch = document.body.querySelector<HTMLInputElement>(".plugin-browser-search");
    expect(retainedSearch).not.toBeNull();
    expect(retainedSearch?.value).toBe("reverb");
    expect(document.body.querySelector<HTMLButtonElement>(".plugin-browser-group button")?.disabled).toBe(true);
  });

  it("retains the effect name while openingPluginEditorId matches", async () => {
    const trackWithEffects: TrackDetail = {
      ...mockTrack,
      effects: [effect1, effect2],
    };

    await renderComponent({ track: trackWithEffects, openingPluginEditorId: "eff-1" });

    const slots = container.querySelectorAll(".insert-slot");
    expect(slots[0].querySelector(".insert-name")?.textContent).toBe("AUMatrixReverb");
    expect((slots[0].querySelector(".insert-name") as HTMLButtonElement).disabled).toBe(true);
    expect(slots[1].querySelector(".insert-name")?.textContent).toBe("Pro-Q 3");
  });

  it("renders health warning badge when plugin health is degraded or crashed", async () => {
    const trackWithHealth: TrackDetail = {
      ...mockTrack,
      effects: [effect1, effect2],
      plugin_health: [
        {
          instance_id: "eff-1",
          status: "crashed",
          reason: "Process terminated unexpectedly",
        },
        {
          instance_id: "eff-2",
          status: "available",
          reason: "",
        },
      ],
    };

    await renderComponent({ track: trackWithHealth });

    const slots = container.querySelectorAll(".insert-slot");

    // First effect: crashed -> unhealthy badge rendered
    expect(slots[0].classList.contains("unhealthy")).toBe(true);
    const badge1 = slots[0].querySelector(".insert-health-badge");
    expect(badge1).not.toBeNull();
    expect(badge1?.getAttribute("title")).toBe("Process terminated unexpectedly");
    expect(badge1?.textContent).toBe("!");

    // Second effect: available -> no badge
    expect(slots[1].classList.contains("unhealthy")).toBe(false);
    expect(slots[1].querySelector(".insert-health-badge")).toBeNull();
  });

  it("exposes the health badge to assistive technology (role + accessible name)", async () => {
    const trackWithHealth: TrackDetail = {
      ...mockTrack,
      effects: [effect1],
      plugin_health: [
        {
          instance_id: "eff-1",
          status: "crashed",
          reason: "Process terminated unexpectedly",
        },
      ],
    };

    await renderComponent({ track: trackWithHealth });

    const badge = container.querySelector(".insert-health-badge") as HTMLElement | null;
    expect(badge).not.toBeNull();
    expect(badge?.getAttribute("role")).toBe("img");
    expect(badge?.getAttribute("aria-label")).toContain("crashed");
    expect(badge?.getAttribute("aria-label")).toContain("Process terminated unexpectedly");
  });

  it("names the bypass action with the plugin and exposes state via aria-pressed", async () => {
    const trackWithEffects: TrackDetail = {
      ...mockTrack,
      effects: [effect1, effect2],
    };

    await renderComponent({ track: trackWithEffects });

    const toggles = [...container.querySelectorAll(".insert-bypass-toggle")] as HTMLButtonElement[];
    expect(toggles.length).toBe(2);
    // Enabled effect: pressing bypasses it; state is machine-readable.
    expect(toggles[0].getAttribute("aria-pressed")).toBe("true");
    expect(toggles[0].getAttribute("aria-label")).toContain("AUMatrixReverb");
    expect(toggles[0].getAttribute("aria-label")).toContain("Bypass");
    // Bypassed effect: pressing enables it.
    expect(toggles[1].getAttribute("aria-pressed")).toBe("false");
    expect(toggles[1].getAttribute("aria-label")).toContain("Pro-Q 3");
    expect(toggles[1].getAttribute("aria-label")).toContain("Enable");
  });

  it("keeps the effect name in the accessible label while the editor is opening", async () => {
    const trackWithEffects: TrackDetail = {
      ...mockTrack,
      effects: [effect1],
    };

    await renderComponent({ track: trackWithEffects, openingPluginEditorId: "eff-1" });

    const nameButton = container.querySelector(".insert-name") as HTMLButtonElement | null;
    expect(nameButton).not.toBeNull();
    expect(nameButton?.disabled).toBe(true);
    expect(nameButton?.getAttribute("aria-busy")).toBe("true");
    // Loading preserves the effect name visually and for screen readers.
    expect(nameButton?.getAttribute("aria-label")).toContain("AUMatrixReverb");
  });
});
