// @vitest-environment jsdom

import React, { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  ChannelStripInserts,
  ChannelStripInsertsProps,
} from "./ChannelStripInserts";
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

  const instrument: EffectInstance = {
    id: "instrument-1",
    plugin_id: { backend: "built_in", id: "float.synth" },
    stable_slot_id: "instrument-slot",
    state_ref: null,
    latency_samples: 0,
    enabled: true,
    params: {},
  };

  const unknownRoleEffect: EffectInstance = {
    id: "unknown-role-1",
    plugin_id: { backend: "clap", id: "Vendor: UnclassifiedPlugin" },
    stable_slot_id: "unknown-slot-1",
    state_ref: null,
    latency_samples: 0,
    enabled: true,
    params: {},
  };

  const catalogEffect = {
    id: "builtin:float.reverb",
    backend: "builtin" as const,
    support: "stable" as const,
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

  async function renderComponent(
    props: Partial<ChannelStripInsertsProps> = {},
  ) {
    const defaultProps: ChannelStripInsertsProps = {
      track: mockTrack,
      busy: false,
      getEffectDisplayName: (eff) =>
        eff.id === "eff-1" ? "AUMatrixReverb" : "Pro-Q 3",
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
        </I18nProvider>,
      );
    });

    return defaultProps;
  }

  function dispatchPointer(element: Element, type: string, x = 0, y = 0) {
    const event = new Event(type, { bubbles: true, cancelable: true });
    Object.defineProperties(event, {
      pointerId: { value: 1 },
      isPrimary: { value: true },
      button: { value: 0 },
      clientX: { value: x },
      clientY: { value: y },
    });
    element.dispatchEvent(event);
    return event;
  }

  async function pointerReorder(
    source: Element,
    list: Element,
    target: Element,
  ) {
    const previousElementFromPoint = document.elementFromPoint;
    Object.defineProperty(document, "elementFromPoint", {
      configurable: true,
      value: () => target,
    });
    try {
      await act(async () => {
        dispatchPointer(source, "pointerdown", 0, 0);
        dispatchPointer(list, "pointermove", 10, 0);
        dispatchPointer(list, "pointerup", 10, 0);
      });
    } finally {
      if (previousElementFromPoint) {
        Object.defineProperty(document, "elementFromPoint", {
          configurable: true,
          value: previousElementFromPoint,
        });
      } else {
        Reflect.deleteProperty(document, "elementFromPoint");
      }
    }
  }

  it("has exactly one trailing add target after a populated chain", async () => {
    await renderComponent({ track: { ...mockTrack, effects: [effect1, effect2] } });
    expect(container.querySelectorAll(".effect-insert-group .plugin-insert-add")).toHaveLength(1);
    expect(container.querySelector(".effect-insert-group .inserts-list > :last-child .plugin-insert-add")).not.toBeNull();
  });

  it("renders empty slot when track has no effects, and calls onAddEffect when clicked", async () => {
    const onAddEffect = vi.fn();
    await renderComponent({
      track: { ...mockTrack, effects: [] },
      onAddEffect,
    });

    const emptySlot = container.querySelector(
      ".insert-slot.empty",
    ) as HTMLButtonElement | null;
    expect(emptySlot).not.toBeNull();
    expect(emptySlot?.textContent).toContain("Empty slot");

    await act(async () => {
      emptySlot?.click();
    });
    expect(onAddEffect).toHaveBeenCalledWith("track-1");
  });

  it("calls onAddEffect when the trailing target is clicked", async () => {
    const onAddEffect = vi.fn();
    await renderComponent({ onAddEffect });

    const addBtn = container.querySelector(
      ".inserts-add-btn",
    ) as HTMLButtonElement | null;
    expect(addBtn).not.toBeNull();

    await act(async () => {
      addBtn?.click();
    });
    expect(onAddEffect).toHaveBeenCalledWith("track-1");
  });

  it("gives the instrument picker an accessible name and disables it while busy", async () => {
    await renderComponent({
      track: { ...mockTrack, kind: "midi" },
      busy: true,
    });
    const picker = container.querySelector(
      'button[aria-label="Instrument browser"]',
    ) as HTMLButtonElement | null;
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
    expect(slots[0].querySelector(".insert-name")?.textContent).toBe(
      "AUMatrixReverb",
    );
    expect(
      slots[0]
        .querySelector(".insert-bypass-toggle")
        ?.getAttribute("aria-pressed"),
    ).toBe("true");

    // Second effect: disabled (bypassed)
    expect(slots[1].classList.contains("bypassed")).toBe(true);
    expect(slots[1].querySelector(".insert-name")?.textContent).toBe("Pro-Q 3");
    expect(
      slots[1]
        .querySelector(".insert-bypass-toggle")
        ?.getAttribute("aria-pressed"),
    ).toBe("false");
  });

  it("calls onToggleBypass when bypass toggle button is clicked", async () => {
    const onToggleBypass = vi.fn();
    const onOpenEditor = vi.fn();
    const trackWithEffects: TrackDetail = {
      ...mockTrack,
      effects: [effect1],
    };

    await renderComponent({
      track: trackWithEffects,
      onToggleBypass,
      onOpenEditor,
    });

    const bypassBtn = container.querySelector(
      ".insert-bypass-toggle",
    ) as HTMLButtonElement | null;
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

    const slot = container.querySelector(
      "button.insert-name",
    ) as HTMLButtonElement | null;
    expect(slot).not.toBeNull();

    await act(async () => {
      slot?.click();
    });

    expect(onOpenEditor).toHaveBeenCalledWith("track-1", "eff-1");
  });

  it("reorders effects with pointer input while preserving the instrument's chain position", async () => {
    const trackWithEffects: TrackDetail = {
      ...mockTrack,
      kind: "midi",
      effects: [effect1, instrument, effect2],
    };
    const onReorderEffects = vi.fn();
    const onRemoveEffect = vi.fn();
    await renderComponent({
      track: trackWithEffects,
      isInstrument: (effect) => effect.plugin_id.id === "float.synth",
      onReorderEffects,
      onRemoveEffect,
    });

    const effectGroup = container.querySelector<HTMLElement>(
      ".effect-insert-group",
    )!;
    const list = effectGroup.querySelector<HTMLElement>(".plugin-insert-list")!;
    const rows = [
      ...effectGroup.querySelectorAll<HTMLElement>(".plugin-insert-row"),
    ];
    await pointerReorder(
      rows[0].querySelector(".plugin-insert-name")!,
      list,
      rows[1],
    );

    expect(onReorderEffects).toHaveBeenCalledWith(
      trackWithEffects,
      [effect2, instrument, effect1],
      effect1,
    );
    expect((rows[0] as HTMLElement).draggable).toBe(false);
    expect(
      container.querySelector(".insert-move-earlier, .insert-move-later"),
    ).toBeNull();
    const removeFirst = effectGroup.querySelector<HTMLButtonElement>(
      ".plugin-insert-remove",
    )!;
    await act(async () => removeFirst.click());
    expect(onRemoveEffect).toHaveBeenCalledWith(trackWithEffects, effect1);
  });

  it("keeps instruments and audio effects in separate lists and reorders instruments in-place", async () => {
    const secondInstrument: EffectInstance = {
      ...instrument,
      id: "instrument-2",
      stable_slot_id: "instrument-slot-2",
    };
    const track: TrackDetail = {
      ...mockTrack,
      kind: "midi",
      effects: [effect1, instrument, effect2, secondInstrument],
    };
    const onReorderEffects = vi.fn();
    await renderComponent({
      track,
      getEffectDisplayName: (effect) => effect.id,
      isInstrument: (effect) => effect.plugin_id.id === "float.synth",
      onReorderEffects,
    });

    const instrumentGroup = container.querySelector<HTMLElement>(
      ".instrument-insert-group",
    )!;
    const effectGroup = container.querySelector<HTMLElement>(
      ".effect-insert-group",
    )!;
    const instrumentRows = [
      ...instrumentGroup.querySelectorAll<HTMLElement>(".plugin-insert-row"),
    ];
    expect(
      instrumentRows.map(
        (row) => row.querySelector(".plugin-insert-name")?.textContent,
      ),
    ).toEqual(["instrument-1", "instrument-2"]);
    expect(effectGroup.querySelectorAll(".plugin-insert-row")).toHaveLength(2);

    await pointerReorder(
      instrumentRows[0]!.querySelector(".plugin-insert-name")!,
      instrumentGroup.querySelector(".plugin-insert-list")!,
      instrumentRows[1]!,
    );

    expect(onReorderEffects).toHaveBeenCalledWith(
      track,
      [effect1, secondInstrument, effect2, instrument],
      instrument,
    );
  });

  it("keeps unknown-role plug-ins in a non-reorderable group and preserves their chain slots", async () => {
    const track: TrackDetail = {
      ...mockTrack,
      kind: "midi",
      effects: [effect1, unknownRoleEffect, instrument, effect2],
    };
    const onReorderEffects = vi.fn();
    const isKnown = (effect: EffectInstance) =>
      effect.id !== unknownRoleEffect.id;
    await renderComponent({
      track,
      getEffectDisplayName: (effect) => effect.id,
      isInstrument: (effect) => effect.plugin_id.id === "float.synth",
      isRoleKnown: isKnown,
      onReorderEffects,
    });

    const unknownGroup = container.querySelector<HTMLElement>(
      ".unknown-insert-group",
    )!;
    const unknownRow =
      unknownGroup.querySelector<HTMLElement>(".plugin-insert-row")!;
    expect(unknownGroup.getAttribute("aria-label")).toBe("Unconfirmed");
    expect(unknownRow.querySelector(".plugin-insert-name")?.textContent).toBe(
      "unknown-role-1",
    );
    expect(unknownRow.dataset.pointerReorderIndex).toBeUndefined();
    expect(
      unknownRow
        .querySelector(".plugin-insert-name")
        ?.getAttribute("aria-keyshortcuts"),
    ).toBeNull();
    await pointerReorder(
      unknownRow.querySelector(".plugin-insert-name")!,
      unknownGroup.querySelector(".plugin-insert-list")!,
      unknownRow,
    );
    expect(onReorderEffects).not.toHaveBeenCalled();

    const effectGroup = container.querySelector<HTMLElement>(
      ".effect-insert-group",
    )!;
    const effectList = effectGroup.querySelector<HTMLElement>(
      ".plugin-insert-list",
    )!;
    const effectRows = [
      ...effectGroup.querySelectorAll<HTMLElement>(".plugin-insert-row"),
    ];
    await pointerReorder(
      effectRows[0]!.querySelector(".plugin-insert-name")!,
      effectList,
      effectRows[1]!,
    );

    expect(onReorderEffects).toHaveBeenCalledWith(
      track,
      [effect2, unknownRoleEffect, instrument, effect1],
      effect1,
    );
  });

  it("does not offer a second instrument picker when a MIDI track has an unknown-role insert", async () => {
    await renderComponent({
      track: { ...mockTrack, kind: "midi", effects: [unknownRoleEffect] },
      isRoleKnown: (effect) => effect.id !== unknownRoleEffect.id,
    });

    expect(
      container.querySelector('button[aria-label="Instrument browser"]'),
    ).toBeNull();
    expect(container.querySelector(".instrument-insert-group")).not.toBeNull();
    expect(container.querySelector(".unknown-insert-group")).not.toBeNull();
  });

  it("ignores same-row and stale-chain pointer gestures", async () => {
    const trackWithEffects: TrackDetail = {
      ...mockTrack,
      effects: [effect1, effect2],
    };
    const onReorderEffects = vi.fn();
    await renderComponent({ track: trackWithEffects, onReorderEffects });
    const list = container.querySelector<HTMLElement>(
      ".effect-insert-group .plugin-insert-list",
    )!;
    const rows = [
      ...container.querySelectorAll<HTMLElement>(
        ".effect-insert-group .plugin-insert-row",
      ),
    ];
    await pointerReorder(
      rows[0].querySelector(".plugin-insert-name")!,
      list,
      rows[0],
    );
    expect(onReorderEffects).not.toHaveBeenCalled();

    await act(async () => {
      dispatchPointer(
        rows[0].querySelector(".plugin-insert-name")!,
        "pointerdown",
      );
    });
    await renderComponent({
      track: { ...trackWithEffects, effects: [effect2, effect1] },
      onReorderEffects,
    });
    const changedList = container.querySelector<HTMLElement>(
      ".effect-insert-group .plugin-insert-list",
    )!;
    const changedRows = [
      ...container.querySelectorAll<HTMLElement>(
        ".effect-insert-group .plugin-insert-row",
      ),
    ];
    await act(async () => {
      dispatchPointer(changedList, "pointermove", 10, 0);
      dispatchPointer(changedList, "pointerup", 10, 0);
    });
    expect(onReorderEffects).not.toHaveBeenCalled();
  });

  it("does not reorder across the instrument/effect boundary", async () => {
    const track: TrackDetail = {
      ...mockTrack,
      kind: "midi",
      effects: [effect1, instrument, effect2],
    };
    const onReorderEffects = vi.fn();
    await renderComponent({
      track,
      isInstrument: (effect) => effect.plugin_id.id === "float.synth",
      onReorderEffects,
    });
    const effectList = container.querySelector<HTMLElement>(
      ".effect-insert-group .plugin-insert-list",
    )!;
    const source = container.querySelector<HTMLElement>(
      ".effect-insert-group .plugin-insert-name",
    )!;
    const instrumentRow = container.querySelector<HTMLElement>(
      ".instrument-insert-group .plugin-insert-row",
    )!;
    await pointerReorder(source, effectList, instrumentRow);
    expect(onReorderEffects).not.toHaveBeenCalled();
  });

  it("does not reorder across track strips", async () => {
    const trackA: TrackDetail = { ...mockTrack, effects: [effect1, effect2] };
    const trackB: TrackDetail = {
      ...mockTrack,
      track_id: "track-2",
      name: "Audio 2",
      effects: [effect1, effect2],
    };
    const onReorderEffects = vi.fn();
    const defaults = {
      busy: false,
      getEffectDisplayName: (effect: EffectInstance) => effect.id,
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
      onReorderEffects,
      isInstrument: () => false,
    } satisfies Omit<ChannelStripInsertsProps, "track">;
    await act(async () => {
      root.render(
        <I18nProvider>
          <>
            <ChannelStripInserts {...defaults} track={trackA} />
            <ChannelStripInserts {...defaults} track={trackB} />
          </>
        </I18nProvider>,
      );
    });
    const groups = [
      ...container.querySelectorAll<HTMLElement>(".effect-insert-group"),
    ];
    const source = groups[0].querySelector<HTMLElement>(".plugin-insert-name")!;
    const sourceList = groups[0].querySelector<HTMLElement>(
      ".plugin-insert-list",
    )!;
    const otherTrackRow =
      groups[1].querySelector<HTMLElement>(".plugin-insert-row")!;
    await pointerReorder(source, sourceList, otherTrackRow);
    expect(onReorderEffects).not.toHaveBeenCalled();
  });

  it("disables all chain mutations while the project is busy", async () => {
    const trackWithEffects: TrackDetail = {
      ...mockTrack,
      effects: [effect1, effect2],
    };
    const onRemoveEffect = vi.fn();
    const onReorderEffects = vi.fn();
    await renderComponent({
      track: trackWithEffects,
      busy: true,
      onRemoveEffect,
      onReorderEffects,
    });

    expect(
      (container.querySelector(".inserts-add-btn") as HTMLButtonElement)
        .disabled,
    ).toBe(true);
    expect(
      (container.querySelector(".insert-bypass-toggle") as HTMLButtonElement)
        .disabled,
    ).toBe(true);
    expect(
      (container.querySelector(".plugin-insert-row") as HTMLElement).draggable,
    ).toBe(false);
    expect(
      (container.querySelector(".insert-remove") as HTMLButtonElement).disabled,
    ).toBe(true);
    await act(async () => {
      (container.querySelector(".insert-remove") as HTMLButtonElement).click();
      dispatchPointer(
        container.querySelector(".plugin-insert-name")!,
        "pointerdown",
      );
      dispatchPointer(
        container.querySelector(".plugin-insert-list")!,
        "pointermove",
        10,
        0,
      );
      dispatchPointer(
        container.querySelector(".plugin-insert-list")!,
        "pointerup",
        10,
        0,
      );
    });
    expect(onRemoveEffect).not.toHaveBeenCalled();
    expect(onReorderEffects).not.toHaveBeenCalled();
  });

  it("supports Alt+ArrowUp and Alt+ArrowDown as accessible keyboard reorder alternatives", async () => {
    const trackWithEffects: TrackDetail = {
      ...mockTrack,
      effects: [effect1, effect2],
    };
    const onReorderEffects = vi.fn();
    await renderComponent({ track: trackWithEffects, onReorderEffects });
    const firstName = container.querySelector<HTMLButtonElement>(
      ".plugin-insert-name",
    )!;
    expect(firstName.getAttribute("aria-keyshortcuts")).toBe(
      "Alt+ArrowUp Alt+ArrowDown",
    );
    expect(firstName.getAttribute("aria-description")).toContain("Alt+↑/↓");

    await act(async () => {
      firstName.dispatchEvent(
        new KeyboardEvent("keydown", {
          key: "ArrowDown",
          altKey: true,
          bubbles: true,
          cancelable: true,
        }),
      );
    });
    expect(onReorderEffects).toHaveBeenCalledWith(
      trackWithEffects,
      [effect2, effect1],
      effect1,
    );
  });

  it("opens the plugin catalog from this strip", async () => {
    const onInsertPlugin = vi.fn();
    const onSetEffectBrowserOpen = vi.fn();
    await renderComponent({
      track: { ...mockTrack, effects: [effect1] },
      effectBrowserOpen: true,
      builtinEffects: [
        { plugin: catalogEffect, description: "Built-in test effect" },
      ],
      onInsertPlugin,
      onSetEffectBrowserOpen,
    });

    expect(
      container
        .querySelector(".inserts-add-btn")
        ?.getAttribute("aria-expanded"),
    ).toBe("true");
    await act(async () => document.querySelector<HTMLButtonElement>(".catalog-pane button")!.click());
    const pluginButton = document.body.querySelector(
      ".catalog-pane:last-child button",
    ) as HTMLButtonElement | null;
    expect(pluginButton?.textContent).toContain("Float Reverb");
    await act(async () => pluginButton?.click());
    expect(onInsertPlugin).not.toHaveBeenCalled();
    await act(async () => document.querySelector<HTMLButtonElement>(".catalog-pane:last-child button")!.click());
    expect(onInsertPlugin).toHaveBeenCalledWith("track-1", catalogEffect);
    expect(onSetEffectBrowserOpen).toHaveBeenCalledWith(false);
  });

  it("keeps an open catalog query while a command temporarily makes the project busy", async () => {
    const props = {
      track: { ...mockTrack, effects: [effect1] },
      effectBrowserOpen: true,
      builtinEffects: [
        { plugin: catalogEffect, description: "Built-in test effect" },
      ],
    };
    await renderComponent(props);
    const search = document.body.querySelector<HTMLInputElement>(
      ".plugin-browser-search",
    )!;
    await act(async () => {
      const setter = Object.getOwnPropertyDescriptor(
        HTMLInputElement.prototype,
        "value",
      )?.set;
      setter?.call(search, "reverb");
      search.dispatchEvent(new Event("input", { bubbles: true }));
    });
    await renderComponent({ ...props, busy: true });

    const retainedSearch = document.body.querySelector<HTMLInputElement>(
      ".plugin-browser-search",
    );
    expect(retainedSearch).not.toBeNull();
    expect(retainedSearch?.value).toBe("reverb");
    expect(
      document.body.querySelector<HTMLButtonElement>(
        ".plugin-browser-group button",
      )?.disabled,
    ).toBe(true);
  });

  it("retains the effect name while openingPluginEditorId matches", async () => {
    const trackWithEffects: TrackDetail = {
      ...mockTrack,
      effects: [effect1, effect2],
    };

    await renderComponent({
      track: trackWithEffects,
      openingPluginEditorId: "eff-1",
    });

    const slots = container.querySelectorAll(".insert-slot");
    expect(slots[0].querySelector(".insert-name")?.textContent).toBe(
      "AUMatrixReverb",
    );
    expect(
      (slots[0].querySelector(".insert-name") as HTMLButtonElement).disabled,
    ).toBe(true);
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
    expect(badge1?.getAttribute("title")).toBe(
      "Process terminated unexpectedly",
    );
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

    const badge = container.querySelector(
      ".insert-health-badge",
    ) as HTMLElement | null;
    expect(badge).not.toBeNull();
    expect(badge?.getAttribute("role")).toBe("img");
    expect(badge?.getAttribute("aria-label")).toContain("crashed");
    expect(badge?.getAttribute("aria-label")).toContain(
      "Process terminated unexpectedly",
    );
  });

  it("names the bypass action with the plugin and exposes state via aria-pressed", async () => {
    const trackWithEffects: TrackDetail = {
      ...mockTrack,
      effects: [effect1, effect2],
    };

    await renderComponent({ track: trackWithEffects });

    const toggles = [
      ...container.querySelectorAll(".insert-bypass-toggle"),
    ] as HTMLButtonElement[];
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

    await renderComponent({
      track: trackWithEffects,
      openingPluginEditorId: "eff-1",
    });

    const nameButton = container.querySelector(
      ".insert-name",
    ) as HTMLButtonElement | null;
    expect(nameButton).not.toBeNull();
    expect(nameButton?.disabled).toBe(true);
    expect(nameButton?.getAttribute("aria-busy")).toBe("true");
    // Loading preserves the effect name visually and for screen readers.
    expect(nameButton?.getAttribute("aria-label")).toContain("AUMatrixReverb");
  });
});
