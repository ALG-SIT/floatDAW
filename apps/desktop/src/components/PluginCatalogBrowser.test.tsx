// @vitest-environment jsdom

import React, { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  BrowserPluginResults,
  PluginCatalogBrowser,
  type BuiltinPluginBrowserEntry,
} from "./PluginCatalogBrowser";
import type { PluginCatalogEntry } from "../types";
import { filterCatalogPlugins, pluginCatalogGroup } from "./PluginCatalogBrowser";

// @ts-expect-error IS_REACT_ACT_ENVIRONMENT is standard for React 18/19
globalThis.IS_REACT_ACT_ENVIRONMENT = true;

const vst3Catalog: PluginCatalogEntry[] = [
  {
    id: "vst3:5653544F7A6F6E65657175616C697A",
    backend: "vst3",
    support: "stable" as const,
    name: "iZotope Ozone 11 Equalizer",
    role: "effect",
    available: true,
    enabled: true,
    bundle_path: "C:\\Program Files\\Common Files\\VST3\\iZotope\\Ozone 11 Equalizer.vst3",
  },
  {
    id: "vst3:5653544D617373697665582D4E4921",
    backend: "vst3",
    support: "stable" as const,
    name: "Massive X",
    role: "instrument",
    available: true,
    enabled: true,
    bundle_path: "C:\\Program Files\\Common Files\\VST3\\Massive X.vst3",
  },
  {
    id: "vst3:554E415641494C41424C4521000000",
    backend: "vst3",
    support: "stable" as const,
    name: "Unavailable Yamaha Effect",
    role: "effect",
    available: false,
    enabled: true,
    availability_reason: "scanner could not load the bundle",
    bundle_path: "C:\\Program Files\\Common Files\\VST3\\Yamaha\\Unavailable.vst3",
  },
  {
    id: "vst3:44495341424C454400000000000000",
    backend: "vst3",
    support: "stable" as const,
    name: "Disabled Effect",
    role: "effect",
    available: true,
    enabled: false,
    bundle_path: "C:\\Program Files\\Common Files\\VST3\\Disabled.vst3",
  },
];

const builtins: BuiltinPluginBrowserEntry[] = [{
  plugin: {
    id: "builtin:float.eq",
    backend: "builtin",
    support: "stable" as const,
    name: "EQ",
    role: "effect",
    available: true,
    enabled: true,
    bundle_path: null,
  },
  description: "Shape tone",
}];

function buttonNamed(container: HTMLElement, name: string): HTMLButtonElement {
  const button = [...container.querySelectorAll("button")]
    .find((candidate) => candidate.textContent?.includes(name));
  if (!(button instanceof HTMLButtonElement)) throw new Error(`button not found: ${name}`);
  return button;
}

describe("PluginCatalogBrowser", () => {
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

  it("lists real-shaped VST3 effects after built-ins and inserts the catalog id", async () => {
    const onInsert = vi.fn();
    await act(async () => {
      root.render(
        <PluginCatalogBrowser
          ariaLabel="Effect browser"
          builtinEntries={builtins}
          catalog={vst3Catalog}
          roles={["effect", "midi_effect"]}
          onInsert={onInsert}
        />,
      );
    });

    expect(container.textContent?.indexOf("EQ")).toBeLessThan(container.textContent?.indexOf("iZotope Ozone") ?? -1);
    for (const label of ["VST3", "iZotope · VST3", "iZotope Ozone 11 Equalizer"]) {
      const summary = Array.from(container.querySelectorAll("summary")).find(el => el.textContent === label)!;
      expect(summary.closest("details")?.open).toBe(false);
      await act(async () => summary.click());
      expect(summary.closest("details")?.open).toBe(true);
    }
    expect(buttonNamed(container, "iZotope Ozone 11 Equalizer").textContent).toContain("Default output");
    await act(async () => buttonNamed(container, "iZotope Ozone 11 Equalizer").click());
    expect(onInsert).toHaveBeenCalledWith(expect.objectContaining({
      id: "vst3:5653544F7A6F6E65657175616C697A",
      role: "effect",
    }));
  });

  it("shows unavailable and disabled entries but prevents insertion", async () => {
    const onInsert = vi.fn();
    await act(async () => {
      root.render(
        <PluginCatalogBrowser
          ariaLabel="Effect browser"
          builtinEntries={builtins}
          catalog={vst3Catalog}
          roles={["effect"]}
          onInsert={onInsert}
        />,
      );
    });

    const unavailable = buttonNamed(container, "Unavailable Yamaha Effect");
    const disabled = buttonNamed(container, "Disabled Effect");
    expect(unavailable.disabled).toBe(true);
    expect(unavailable.textContent).toContain("scanner could not load the bundle");
    expect(disabled.disabled).toBe(true);
    expect(disabled.textContent).toContain("Disabled");
    unavailable.click();
    disabled.click();
    expect(onInsert).not.toHaveBeenCalled();
  });

  it("lists external instruments in the Instrument picker", async () => {
    await act(async () => {
      root.render(
        <PluginCatalogBrowser
          ariaLabel="Instrument browser"
          builtinEntries={[]}
          catalog={vst3Catalog}
          roles={["instrument"]}
          onInsert={vi.fn()}
        />,
      );
    });

    expect(container.textContent).toContain("Massive X");
    expect(container.textContent).not.toContain("Ozone 11 Equalizer");
  });

  it("marks experimental formats in the format menu and the Browser status (ADR-0140)", async () => {
    const experimental = vst3Catalog.map(plugin => ({ ...plugin, support: "experimental" as const }));
    await act(async () => {
      root.render(
        <PluginCatalogBrowser ariaLabel="Effect browser" builtinEntries={builtins} catalog={experimental}
          roles={["effect", "midi_effect"]} onInsert={vi.fn()} />,
      );
    });
    const labels = [...container.querySelectorAll("summary")].map(el => el.textContent);
    expect(labels).toContain("VST3 (Experimental)");
    expect(labels).toContain("iZotope · VST3");
    expect(labels).not.toContain("VST3");

    await act(async () => {
      root.render(<BrowserPluginResults catalog={experimental} query="massive" canInsert={() => true} onInsert={vi.fn()} />);
    });
    expect(container.textContent).toContain("Experimental");
    await act(async () => {
      root.render(<BrowserPluginResults catalog={vst3Catalog} query="massive" canInsert={() => true} onInsert={vi.fn()} />);
    });
    expect(container.textContent).not.toContain("Experimental");
  });

  it("marks experimental plug-ins in the mixer picker's search results (ADR-0140)", async () => {
    const search = async (catalog: PluginCatalogEntry[]) => {
      await act(async () => {
        root.render(
          <div>
            <button type="button">Add effect</button>
            <PluginCatalogBrowser ariaLabel="Effect browser" builtinEntries={builtins} catalog={catalog}
              roles={["effect", "midi_effect"]} onInsert={vi.fn()} overlay />
          </div>,
        );
      });
      const input = document.body.querySelector<HTMLInputElement>(".plugin-ux-picker .plugin-browser-search")!;
      await act(async () => {
        Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, "ozone");
        input.dispatchEvent(new Event("input", { bubbles: true }));
      });
      // The format heading is not shown while searching, so each row carries the level itself.
      return [...document.body.querySelectorAll<HTMLButtonElement>(".plugin-ux-picker .catalog-pane button")]
        .map(button => ({ label: button.textContent, title: button.title }));
    };
    const experimental = vst3Catalog.map(plugin => ({ ...plugin, support: "experimental" as const }));
    expect(await search(experimental)).toContainEqual({
      label: "iZotope Ozone 11 Equalizer · VST3 (Experimental)", title: "iZotope Ozone 11 Equalizer (Experimental)",
    });
    expect(await search(vst3Catalog)).toContainEqual({
      label: "iZotope Ozone 11 Equalizer · VST3", title: "iZotope Ozone 11 Equalizer",
    });
  });

  it("makes a catalog instrument discoverable from the main Browser query", async () => {
    const onInsert = vi.fn();
    await act(async () => {
      root.render(
        <BrowserPluginResults
          catalog={vst3Catalog}
          query="massive"
          canInsert={() => true}
          onInsert={onInsert}
        />,
      );
    });

    expect(container.textContent).toContain("Massive X");
    expect(container.textContent).not.toContain("Ozone");
    await act(async () => buttonNamed(container, "Massive X").click());
    expect(onInsert).toHaveBeenCalledWith(expect.objectContaining({ role: "instrument" }));
  });

  it("focuses search, dismisses from Escape or outside click, and returns focus to its trigger", async () => {
    const onDismiss = vi.fn();
    const onInsert = vi.fn();
    await act(async () => {
      root.render(
        <div>
          <button type="button">Add effect</button>
          <PluginCatalogBrowser
            ariaLabel="Effect browser"
            builtinEntries={builtins}
            catalog={vst3Catalog}
            roles={["effect"]}
            onInsert={onInsert}
            onDismiss={onDismiss}
            overlay
          />
        </div>,
      );
    });

    const trigger = buttonNamed(container, "Add effect");
    const search = document.body.querySelector<HTMLInputElement>(".plugin-ux-picker .plugin-browser-search");
    expect(search).not.toBeNull();
    expect(document.activeElement).toBe(search);
    expect(container.querySelector(".plugin-ux-picker")).toBeNull();
    await act(async () => search!.parentElement!.dispatchEvent(new Event("scroll")));
    expect(onDismiss).not.toHaveBeenCalled();
    await act(async () => document.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true })));
    expect(onDismiss).toHaveBeenCalledTimes(1);
    expect(document.activeElement).toBe(trigger);

    await act(async () => document.body.dispatchEvent(new PointerEvent("pointerdown", { bubbles: true })));
    expect(onDismiss).toHaveBeenCalledTimes(2);
  });

  it("keeps the portal picker inside the viewport when its trigger is near the edge", async () => {
    await act(async () => {
      root.render(
        <div>
          <button type="button">Add effect</button>
          <PluginCatalogBrowser ariaLabel="Effect browser" builtinEntries={builtins} catalog={vst3Catalog}
            roles={["effect"]} onInsert={vi.fn()} overlay />
        </div>,
      );
    });
    const trigger = buttonNamed(container, "Add effect");
    vi.spyOn(trigger, "getBoundingClientRect").mockReturnValue({
      x: window.innerWidth - 20, y: 120, left: window.innerWidth - 20, right: window.innerWidth - 4,
      top: 120, bottom: 148, width: 16, height: 28, toJSON: () => ({}),
    });
    await act(async () => window.dispatchEvent(new Event("resize")));
    const picker = document.body.querySelector<HTMLElement>(".plugin-ux-picker");
    expect(picker).not.toBeNull();
    expect(Number.parseFloat(picker!.style.left)).toBeLessThanOrEqual(window.innerWidth - 179 - 8);
  });

  it("AUは表示名の「メーカー: 製品」でメーカー別に分け、区切りなしはその他、検索はメーカー名にも掛かる", async () => {
    const au = (id: string, name: string): PluginCatalogEntry => ({
      id, backend: "au", support: "stable" as const, name, role: "effect", available: true, enabled: true, bundle_path: null,
    });
    const catalog = [au("au:1", "Apple: AUDelay"), au("au:2", "Apple: AUReverb"), au("au:3", "Soundtoys: Decapitator"), au("au:4", "Loner")];
    expect(pluginCatalogGroup(catalog[0], "Built-in", "Other")).toBe("Apple · AU");
    expect(pluginCatalogGroup(catalog[3], "Built-in", "Other")).toBe("Other · AU");
    expect(filterCatalogPlugins(catalog, "soundtoys").map(p => p.id)).toEqual(["au:3"]);
    await act(async () => {
      root.render(<PluginCatalogBrowser ariaLabel="Effect browser" builtinEntries={[]} catalog={catalog} roles={["effect"]} onInsert={vi.fn()} />);
    });
    const labels = [...container.querySelectorAll("summary")].map(el => el.textContent);
    expect(labels).toEqual(expect.arrayContaining(["Apple · AU", "Soundtoys · AU", "Other · AU"]));
  });
});
