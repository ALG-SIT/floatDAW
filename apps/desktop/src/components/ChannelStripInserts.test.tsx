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
      getEffectDisplayName: (eff) => eff.id === "eff-1" ? "AUMatrixReverb" : "Pro-Q 3",
      openingPluginEditorId: null,
      onOpenEditor: vi.fn(),
      onToggleBypass: vi.fn(),
      onAddEffect: vi.fn(),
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
    expect(slots[0].querySelector(".insert-bypass-toggle")?.textContent).toBe("●");

    // Second effect: disabled (bypassed)
    expect(slots[1].classList.contains("bypassed")).toBe(true);
    expect(slots[1].querySelector(".insert-name")?.textContent).toBe("Pro-Q 3");
    expect(slots[1].querySelector(".insert-bypass-toggle")?.textContent).toBe("○");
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

  it("displays loading indicator '...' when openingPluginEditorId matches", async () => {
    const trackWithEffects: TrackDetail = {
      ...mockTrack,
      effects: [effect1, effect2],
    };

    await renderComponent({ track: trackWithEffects, openingPluginEditorId: "eff-1" });

    const slots = container.querySelectorAll(".insert-slot");
    expect(slots[0].querySelector(".insert-name")?.textContent).toBe("...");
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
});
