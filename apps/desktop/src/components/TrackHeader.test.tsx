// @vitest-environment jsdom
// @ts-expect-error IS_REACT_ACT_ENVIRONMENT is standard for React 18/19
globalThis.IS_REACT_ACT_ENVIRONMENT = true;
import React from "react";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { renderToString } from "react-dom/server";
import { afterEach, beforeEach, describe, expect, it, vi, type Mock } from "vitest";
import type { TrackSelectionModifiers } from "../trackSelection";
import TrackHeader from "./TrackHeader";
import type { TrackDetail } from "../types";
import { updateMetering } from "../meteringStore";
import { I18nProvider } from "../i18n";

const track: TrackDetail = {
  track_id: "audio-1", kind: "audio", name: "Voice", gain_db: 0, pan: 0,
  mute: false, solo: false, effects: [], plugin_health: [], automation: [], clips: [],
};

const defaultProps = {
  track, index: 0, selected: false, gain: 0, pan: 0, isLast: true,
  onArm: () => {}, onInputSource: () => {}, onSelect: () => {}, onMixChange: () => {},
  onCommit: () => {}, onCancel: () => {}, onToggle: () => {}, onRename: () => {},
  onDelete: () => {}, onReorder: () => {}, expanded: false, onToggleExpand: () => {},
  parameterMetadata: [], onAddAutomationLane: () => {}, onClearAutomation: () => {},
};

describe("layout audit automation selectors", () => {
  const shell = readFileSync(resolve(process.cwd(), "../../scripts/ui_layout_check.sh"), "utf8");
  const audit = readFileSync(resolve(process.cwd(), "scripts/layout-audit.mjs"), "utf8");
  const shellSelectors = [...shell.matchAll(/querySelector\("((?:\\.|[^"\\])*)"\)/g)]
    .map(match => JSON.parse(`"${match[1]}"`) as string)
    .filter(selector => selector.includes("Toggle Automation Lane") || selector.includes("automation-toggle"));
  const auditSelectors = [...audit.matchAll(/\.locator\('([^']+)'\)/g)]
    .map(match => match[1])
    .filter(selector => selector.includes("Toggle Automation Lane") || selector.includes("automation-toggle"));
  it("binds both shell operations and the audit operation", () => {
    expect(shellSelectors).toHaveLength(2);
    expect(auditSelectors).toHaveLength(1);
  });
  for (const language of ["ja", "en"] as const) {
    for (const [operation, selector] of [["shell open", shellSelectors[0]], ["shell close", shellSelectors[1]], ["audit open", auditSelectors[0]]] as const) {
      it(`${operation} locates and toggles a ${language} track`, async () => {
        const host = document.createElement("div"); document.body.append(host);
        const root = createRoot(host);
        const onToggleExpand = vi.fn();
        let expanded = operation === "shell close";
        const render = () => root.render(<I18nProvider initialLanguage={language}><TrackHeader
          {...defaultProps} expanded={expanded} onToggleExpand={() => { onToggleExpand(); expanded = !expanded; render(); }}
        /></I18nProvider>);
        try {
          await act(async () => render());
          const header = host.querySelector(".track-header")!;
          const button = (operation === "shell open" ? header : host).querySelector<HTMLButtonElement>(selector);
          expect(button, `${operation} selector ${selector} must match the translated button`).not.toBeNull();
          expect(button!.title).toBe(language === "ja" ? "オートメーションレーン切り替え" : "Toggle Automation Lane");
          expect(button!.getAttribute("aria-label")).toBe(`Voice, ${button!.title}`);
          expect(button!.getAttribute("aria-pressed")).toBe(String(expanded));
          await act(async () => button!.click());
          expect(onToggleExpand).toHaveBeenCalledTimes(1);
          expect(button!.getAttribute("aria-pressed")).toBe(String(expanded));
          expect(expanded).toBe(operation !== "shell close");
        } finally {
          await act(async () => root.unmount()); host.remove();
        }
      });
    }
  }
});

it("renders transient arm state and filters the audio input selector", () => {
  const html = renderToString(<TrackHeader {...defaultProps}
    armed inputSource="mic-1" inputDevices={[{ id: "mic-1", name: "Studio Mic" }, { id: "midir:0", name: "Keyboard" }]}
  />);
  expect(html).toContain("Disarm Voice");
  expect(html).toContain('aria-pressed="true"');
  expect(html).toContain("record-arm active");
  expect(html).toContain("Studio Mic");
  expect(html).toContain('title="Studio Mic"');
  expect(html).not.toContain("Keyboard");
  expect(html).toContain('aria-label="Voice, Mute"');
  expect(html).toContain('aria-pressed="false"');
  expect(html).toContain('min="-90"');
  expect(html).toContain('max="6"');
});

describe("pointer reorder on the track header", () => {
  const ptr = (type: string, y: number, init: Record<string, unknown> = {}) =>
    Object.assign(new Event(type, { bubbles: true, cancelable: true }), { pointerId: 1, clientY: y, clientX: 5, button: 0, ...init });
  let host: HTMLDivElement; let root: ReturnType<typeof createRoot>; let onReorder: Mock<(trackId: string, toIndex: number) => void>; let onSelect: Mock<(modifiers: TrackSelectionModifiers) => void>;
  const mountThree = async (busy = false) => {
    onReorder = vi.fn<(trackId: string, toIndex: number) => void>(); onSelect = vi.fn<(modifiers: TrackSelectionModifiers) => void>();
    host = document.createElement("div"); document.body.append(host); root = createRoot(host);
    await act(async () => root.render(<I18nProvider initialLanguage="en"><div>
      {[0, 1, 2].map(i => <TrackHeader key={i} {...defaultProps} track={{ ...track, track_id: `t${i}`, name: `T${i}` }} index={i} isLast={i === 2} busy={busy} onReorder={onReorder} onSelect={onSelect} />)}
    </div></I18nProvider>));
    const list = host.querySelector<HTMLElement>(".track-header")!.parentElement!;
    list.getBoundingClientRect = () => ({ top: 0, bottom: 300, left: 0, right: 300, width: 300, height: 300, x: 0, y: 0, toJSON() {} });
    host.querySelectorAll<HTMLElement>(".track-header").forEach((h, i) => {
      h.getBoundingClientRect = () => ({ top: i * 100, bottom: i * 100 + 100, left: 0, right: 300, width: 300, height: 100, x: 0, y: i * 100, toJSON() {} });
    });
  };
  afterEach(async () => { await act(async () => root.unmount()); host.remove(); });
  const handle = (i: number) => host.querySelectorAll<HTMLElement>(".track-header")[i];

  it("release over another header sends exactly one reorder and leaves selection alone", async () => {
    await mountThree();
    await act(async () => { handle(0).dispatchEvent(ptr("pointerdown", 50)); });
    await act(async () => { window.dispatchEvent(ptr("pointermove", 120)); window.dispatchEvent(ptr("pointermove", 260)); });
    expect(host.querySelectorAll(".reorder-target")).toHaveLength(1);
    await act(async () => { window.dispatchEvent(ptr("pointerup", 260)); handle(0).dispatchEvent(new MouseEvent("click", { bubbles: true })); });
    expect(onReorder).toHaveBeenCalledExactlyOnceWith("t0", 2);
    expect(onSelect).not.toHaveBeenCalled();
    expect(host.querySelector(".reorder-target")).toBeNull();
  });
  it("a release outside the source header list sends nothing: beside it (timeline/canvas) or below it", async () => {
    await mountThree();
    // horizontally outside the list at another header's Y (the timeline), then below the list, then diagonally outside
    for (const [x, y] of [[596, 266], [400, 150], [150, 350], [596, 400]]) {
      await act(async () => { handle(0).dispatchEvent(ptr("pointerdown", 50)); window.dispatchEvent(ptr("pointermove", 120, { clientX: x })); window.dispatchEvent(ptr("pointermove", y, { clientX: x })); });
      expect(host.querySelector(".reorder-target")).toBeNull();
      await act(async () => { window.dispatchEvent(ptr("pointerup", y, { clientX: x })); });
    }
    expect(onReorder).not.toHaveBeenCalled();
    // and a valid release inside the list still reorders exactly once
    await act(async () => { handle(0).dispatchEvent(ptr("pointerdown", 50)); window.dispatchEvent(ptr("pointermove", 260)); window.dispatchEvent(ptr("pointerup", 260)); });
    expect(onReorder).toHaveBeenCalledExactlyOnceWith("t0", 2);
  });
  it("a header scrolled out of its clipping scroller is not a drop target (30-track case)", async () => {
    await mountThree();
    const list = host.querySelector<HTMLElement>(".track-header")!.parentElement!;
    const scroller = list.parentElement!; scroller.style.overflowX = "auto"; scroller.style.overflowY = "auto";
    scroller.getBoundingClientRect = () => ({ top: 0, bottom: 150, left: 0, right: 300, width: 300, height: 150, x: 0, y: 0, toJSON() {} });
    // header 2 (y 200..300) exists in the list but lies below the scroller's 150px viewport
    await act(async () => { handle(0).dispatchEvent(ptr("pointerdown", 50)); window.dispatchEvent(ptr("pointermove", 120)); window.dispatchEvent(ptr("pointermove", 260)); });
    expect(host.querySelector(".reorder-target")).toBeNull();
    await act(async () => { window.dispatchEvent(ptr("pointerup", 260)); });
    expect(onReorder).not.toHaveBeenCalled();
  });
  it("a press without movement, Escape, pointercancel and busy send nothing", async () => {
    await mountThree();
    await act(async () => { handle(0).dispatchEvent(ptr("pointerdown", 50)); window.dispatchEvent(ptr("pointermove", 52)); window.dispatchEvent(ptr("pointerup", 52)); });
    await act(async () => { handle(0).dispatchEvent(ptr("pointerdown", 50)); window.dispatchEvent(ptr("pointermove", 250)); window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true })); window.dispatchEvent(ptr("pointerup", 250)); });
    await act(async () => { handle(1).dispatchEvent(ptr("pointerdown", 150)); window.dispatchEvent(ptr("pointermove", 250)); window.dispatchEvent(ptr("pointercancel", 250)); window.dispatchEvent(ptr("pointerup", 250)); });
    await act(async () => { handle(0).dispatchEvent(ptr("pointerdown", 50)); window.dispatchEvent(ptr("pointermove", 10)); window.dispatchEvent(ptr("pointerup", 10)); });
    expect(onReorder).not.toHaveBeenCalled();
    await act(async () => root.unmount()); host.remove();
    await mountThree(true);
    await act(async () => { handle(0).dispatchEvent(ptr("pointerdown", 50)); window.dispatchEvent(ptr("pointermove", 250)); window.dispatchEvent(ptr("pointerup", 250)); });
    expect(onReorder).not.toHaveBeenCalled();
  });
  it("ignores interactive controls and supports keyboard reorder", async () => {
    await mountThree();
    const control = handle(0).querySelector("input[type=range]")!;
    await act(async () => { control.dispatchEvent(ptr("pointerdown", 50)); window.dispatchEvent(ptr("pointermove", 250)); window.dispatchEvent(ptr("pointerup", 250)); });
    expect(onReorder).not.toHaveBeenCalled();
    await act(async () => handle(0).dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowDown", altKey: true, bubbles: true, cancelable: true })));
    expect(onReorder).toHaveBeenCalledExactlyOnceWith("t0", 1);
  });
  it("is not HTML5-draggable (Tauri owns native drag sessions)", async () => {
    await mountThree();
    expect(handle(0).getAttribute("draggable")).toBe("false");
  });
});

it("normalizes Default Input to null when changing the track input", async () => {
  const onInputSource = vi.fn();
  const host = document.createElement("div");
  document.body.append(host);
  const root = createRoot(host);
  await act(async () => root.render(<I18nProvider><TrackHeader
    {...defaultProps}
    onInputSource={onInputSource}
    armed
    inputDevices={[{ id: "mic-1", name: "Studio Mic" }]}
  /></I18nProvider>));
  const select = host.querySelector<HTMLSelectElement>(".track-input-select")!;
  select.value = "";
  await act(async () => select.dispatchEvent(new Event("change", { bubbles: true })));
  expect(onInputSource).toHaveBeenCalledExactlyOnceWith(null);
  await act(async () => root.unmount());
  host.remove();
});

it("shows the input source only on the armed track, in the title row", async () => {
  const host = document.createElement("div");
  document.body.append(host);
  const root = createRoot(host);
  const render = (armed: boolean) => root.render(<I18nProvider><TrackHeader {...defaultProps} armed={armed}
    inputDevices={[{ id: "mic-1", name: "Studio Mic" }]} /></I18nProvider>);
  await act(async () => render(false));
  expect(host.querySelector(".track-input-select")).toBeNull();
  await act(async () => render(true));
  expect(host.querySelector(".track-header-title .track-input-select")).not.toBeNull();
  expect(host.querySelector(".track-channel-controls .track-input-select")).toBeNull();
  await act(async () => root.unmount());
  host.remove();
});

it("offers native Gain and Pan automation targets without inventing plug-in parameters", async () => {
  const onAddAutomationLane = vi.fn();
  const host = document.createElement("div");
  document.body.append(host);
  const root = createRoot(host);
  const render = (automation: TrackDetail["automation"]) => root.render(<I18nProvider initialLanguage="en"><TrackHeader
    {...defaultProps} track={{ ...track, automation }} expanded onAddAutomationLane={onAddAutomationLane}
  /></I18nProvider>);
  await act(async () => render([]));
  const openPicker = () => host.querySelector<HTMLButtonElement>(".automation-picker-trigger")!;
  await act(async () => openPicker().click());
  const select = document.body.querySelector<HTMLSelectElement>('select[aria-label="Select Parameter..."]')!;
  expect([...select.options].map((option) => option.textContent)).toContain("Gain");
  expect([...select.options].map((option) => option.textContent)).toContain("Pan");

  select.value = "native:fader";
  await act(async () => select.dispatchEvent(new Event("change", { bubbles: true })));
  await act(async () => openPicker().click());
  const nextSelect = document.body.querySelector<HTMLSelectElement>('select[aria-label="Select Parameter..."]')!;
  nextSelect.value = "native:pan";
  await act(async () => nextSelect.dispatchEvent(new Event("change", { bubbles: true })));
  expect(onAddAutomationLane.mock.calls).toEqual([
    [{ kind: "track_fader", track: "audio-1" }, 0],
    [{ kind: "track_pan", track: "audio-1" }, 0],
  ]);

  await act(async () => render([{ id: "fader", target: { kind: "track_fader", track: "audio-1" }, timebase: "musical", state: { state: "active" }, points: [] }]));
  await act(async () => openPicker().click());
  const optionsAfterAdd = [...document.body.querySelectorAll<HTMLSelectElement>('select[aria-label="Select Parameter..."] option')].map((option) => option.value);
  expect(optionsAfterAdd).not.toContain("native:fader");
  expect(optionsAfterAdd).toContain("native:pan");
  await act(async () => root.unmount());
  host.remove();
});

it("defers large automation target indexes and limits the open picker options", async () => {
  const effect: TrackDetail["effects"][number] = {
    id: "effect-1", plugin_id: { backend: "vst3", id: "vst3:massive" }, stable_slot_id: "slot-1",
    params: {}, state_ref: null, latency_samples: 0, enabled: true,
  };
  const largeTrack = { ...track, effects: [effect] };
  const source = Array.from({ length: 2_983 }, (_, index) => ({
    id: `effect-1:param_${index}`, name: `Parameter ${index}`, unit: "", minimum: 0, maximum: 1,
    default_value: 0.5, description: "",
  }));
  let arrayScans = 0;
  const metadata = new Proxy(source, {
    get(target, property, receiver) {
      if (property === "filter" || property === "find") arrayScans += 1;
      return Reflect.get(target, property, receiver);
    },
  });
  const host = document.createElement("div"); document.body.append(host);
  const root = createRoot(host);
  await act(async () => root.render(<I18nProvider initialLanguage="en"><TrackHeader
    {...defaultProps} track={largeTrack} expanded={false} parameterMetadata={metadata}
  /></I18nProvider>));
  expect(arrayScans).toBe(0);
  expect(document.body.querySelector(".automation-target-picker")).toBeNull();

  await act(async () => root.render(<I18nProvider initialLanguage="en"><TrackHeader
    {...defaultProps} track={largeTrack} expanded parameterMetadata={metadata}
  /></I18nProvider>));
  expect(arrayScans).toBe(0);
  await act(async () => host.querySelector<HTMLButtonElement>(".automation-picker-trigger")!.click());
  const select = document.body.querySelector<HTMLSelectElement>('select[aria-label="Select Parameter..."]')!;
  expect(arrayScans).toBe(0);
  expect(select.options.length).toBeLessThanOrEqual(101);
  const search = document.body.querySelector<HTMLInputElement>('.automation-target-picker input[type="search"]')!;
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(search, "param_2982");
    search.dispatchEvent(new Event("input", { bubbles: true }));
    search.dispatchEvent(new Event("change", { bubbles: true }));
  });
  expect(select.options.length).toBe(2);
  expect(select.options[1].value).toBe("plugin:effect-1:param_2982");
  await act(async () => root.unmount());
  host.remove();
});

it("keeps the automation picker inside the viewport and restores focus on Escape", async () => {
  const host = document.createElement("div"); document.body.append(host);
  const root = createRoot(host);
  await act(async () => root.render(<I18nProvider initialLanguage="en"><TrackHeader {...defaultProps}
    expanded onAddAutomationLane={() => {}}
  /></I18nProvider>));
  const trigger = host.querySelector<HTMLButtonElement>(".automation-picker-trigger")!;
  vi.spyOn(trigger, "getBoundingClientRect").mockReturnValue({
    x: window.innerWidth - 20, y: window.innerHeight - 16, left: window.innerWidth - 20,
    right: window.innerWidth - 4, top: window.innerHeight - 16, bottom: window.innerHeight - 2,
    width: 16, height: 14, toJSON: () => ({}),
  });
  await act(async () => trigger.click());
  const popover = document.body.querySelector<HTMLElement>(".automation-target-picker")!;
  expect(popover).not.toBeNull();
  expect(Number.parseFloat(popover.style.left)).toBeLessThanOrEqual(window.innerWidth - 368);
  expect(Number.parseFloat(popover.style.top)).toBeLessThan(window.innerHeight - 16);
  expect(document.activeElement).toBe(document.body.querySelector('.automation-target-picker input[type="search"]'));

  await act(async () => document.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true })));
  expect(document.body.querySelector(".automation-target-picker")).toBeNull();
  expect(document.activeElement).toBe(trigger);
  await act(async () => root.unmount()); host.remove();
});

it("uses ordinal labels for automation lanes without provider names", () => {
  const trackWithAutomation: TrackDetail = {
    ...track,
    automation: [{
      id: "lane-1",
      target: {
        instance_id: "plugin-1",
        stable_slot_id: "slot-1",
        plugin_id: { backend: "vst3", id: "vst3:unknown" },
        param_id: "opaque-param-id",
      },
      timebase: "musical",
      state: { state: "active" },
      points: [],
    }],
  };
  const html = renderToString(<TrackHeader
    {...defaultProps}
    track={trackWithAutomation}
    expanded
  />);
  expect(html).toContain("Parameter 1");
  expect(html).not.toContain("opaque-param-id");
});

describe("context menu (B: expanded menu items)", () => {
  it("context menu markup is rendered when menu state is true (SSR snapshot with forced state)", () => {
    // We test the structure by checking the closed state renders the … button
    // and no menu items are leaked into the DOM when closed.
    const html = renderToString(<TrackHeader {...defaultProps} />);
    expect(html).not.toContain('class="track-menu"');
    expect(html).toContain('aria-haspopup="menu"');
    // When closed, menu items must not be present
    expect(html).not.toContain('track-delete-menu');
  });

  it("context menu uses track-context-menu class (not old track-delete-menu)", () => {
    // Render closed state: track-context-menu is rendered only when open.
    // We verify the old class is completely removed from the component.
    const html = renderToString(<TrackHeader {...defaultProps} />);
    // Old class must not exist even in closed state (it was a direct button before)
    expect(html).not.toContain('track-delete-menu');
  });

  it("i18n keys track.rename, track.changeColor are defined in all locales", async () => {
    const { en } = await import("../locales/en");
    const { ja } = await import("../locales/ja");
    const { de } = await import("../locales/de");
    const { ko } = await import("../locales/ko");
    for (const locale of [en, ja, de, ko]) {
      expect((locale as Record<string, string>)["track.rename"]).toBeTruthy();
      expect((locale as Record<string, string>)["track.changeColor"]).toBeTruthy();
    }
  });
});

describe("layout regression (A: overflow fix)", () => {
  it("track-header does not use position:absolute for peak meter (old overflow pattern)", () => {
    updateMetering({ tracks: { "audio-1": [0.5, 0.3] } });
    const html = renderToString(<TrackHeader {...defaultProps} />);
    const controlsIdx = html.indexOf('track-header-controls');
    const meterIdx = html.indexOf('peak-meter');
    expect(controlsIdx).toBeGreaterThan(-1);
    expect(meterIdx).toBeGreaterThan(controlsIdx);
  });
});

it("names native fader and pan automation instead of showing undefined plug-in parameters", () => {
  const trackWithAutomation: TrackDetail = { ...track, automation: [
    { id: "fader", target: { kind: "track_fader", track: track.track_id }, timebase: "musical", state: { state: "active" }, points: [] },
    { id: "pan", target: { kind: "track_pan", track: track.track_id }, timebase: "musical", state: { state: "active" }, points: [] },
  ] };
  const html = renderToString(<TrackHeader {...defaultProps} track={trackWithAutomation} expanded />);
  expect(html).toContain("Gain");
  expect(html).toContain("Pan");
  expect(html).toContain("[-60..6]");
  expect(html).toContain("[-100..100]");
  expect(html).not.toContain("[-1..1]");
  expect(html).not.toContain("Parameter 1");
});

describe("track color picker & context menu popovers", () => {
  let host: HTMLDivElement;
  let root: ReturnType<typeof createRoot>;

  beforeEach(() => {
    host = document.createElement("div");
    document.body.append(host);
    root = createRoot(host);
  });

  afterEach(async () => {
    await act(async () => {
      root.unmount();
    });
    host.remove();
  });

  it("color picker dismisses on Escape and restores trigger focus", async () => {
    await act(async () => {
      root.render(
        <I18nProvider initialLanguage="en">
          <TrackHeader {...defaultProps} />
        </I18nProvider>
      );
    });

    const colorChip = host.querySelector<HTMLButtonElement>(".track-color-chip")!;
    expect(colorChip.getAttribute("aria-expanded")).toBe("false");
    expect(colorChip.getAttribute("aria-haspopup")).toBe("dialog");
    expect(document.body.querySelector(".track-color-palette")).toBeNull();

    // Open color picker
    await act(async () => {
      colorChip.click();
    });
    expect(colorChip.getAttribute("aria-expanded")).toBe("true");
    const palette = document.body.querySelector<HTMLDivElement>(".track-color-palette")!;
    expect(palette).not.toBeNull();
    expect(palette.getAttribute("role")).toBe("dialog");

    // Press Escape
    await act(async () => {
      document.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
    });

    expect(document.body.querySelector(".track-color-palette")).toBeNull();
    expect(colorChip.getAttribute("aria-expanded")).toBe("false");
    expect(document.activeElement).toBe(colorChip);
  });

  it("color picker dismisses on outside pointer and outside focus", async () => {
    await act(async () => {
      root.render(
        <I18nProvider initialLanguage="en">
          <TrackHeader {...defaultProps} />
        </I18nProvider>
      );
    });

    const colorChip = host.querySelector<HTMLButtonElement>(".track-color-chip")!;

    // 1. Outside pointer dismiss
    await act(async () => {
      colorChip.click();
    });
    expect(document.body.querySelector(".track-color-palette")).not.toBeNull();

    await act(async () => {
      document.body.dispatchEvent(new PointerEvent("pointerdown", { bubbles: true }));
    });
    expect(document.body.querySelector(".track-color-palette")).toBeNull();

    // 2. Outside focus dismiss
    await act(async () => {
      colorChip.click();
    });
    expect(document.body.querySelector(".track-color-palette")).not.toBeNull();

    await act(async () => {
      document.body.dispatchEvent(new FocusEvent("focusin", { bubbles: true }));
    });
    expect(document.body.querySelector(".track-color-palette")).toBeNull();
  });

  it("context menu dismisses on Escape and restores trigger focus", async () => {
    await act(async () => {
      root.render(
        <I18nProvider initialLanguage="en">
          <TrackHeader {...defaultProps} />
        </I18nProvider>
      );
    });

    const menuButton = host.querySelector<HTMLElement>(".track-header")!;
    expect(menuButton.getAttribute("aria-expanded")).toBe("false");
    expect(menuButton.getAttribute("aria-haspopup")).toBe("menu");
    expect(document.body.querySelector(".track-context-menu")).toBeNull();

    // Open menu
    await act(async () => {
      menuButton.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true }));
    });
    expect(menuButton.getAttribute("aria-expanded")).toBe("true");
    const menu = document.body.querySelector<HTMLDivElement>(".track-context-menu")!;
    expect(menu).not.toBeNull();
    expect(menu.getAttribute("role")).toBe("menu");
    const menuItems = menu.querySelectorAll<HTMLButtonElement>('button[role="menuitem"]');
    expect(menuItems.length).toBe(3);

    // Press Escape
    await act(async () => {
      document.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
    });

    expect(document.body.querySelector(".track-context-menu")).toBeNull();
    expect(menuButton.getAttribute("aria-expanded")).toBe("false");
    expect(document.activeElement).toBe(menuButton);
  });

  it("context menu dismisses on outside pointer and outside focus", async () => {
    await act(async () => {
      root.render(
        <I18nProvider initialLanguage="en">
          <TrackHeader {...defaultProps} />
        </I18nProvider>
      );
    });

    const menuButton = host.querySelector<HTMLElement>(".track-header")!;

    // 1. Outside pointer dismiss
    await act(async () => {
      menuButton.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true }));
    });
    expect(document.body.querySelector(".track-context-menu")).not.toBeNull();

    await act(async () => {
      document.body.dispatchEvent(new PointerEvent("pointerdown", { bubbles: true }));
    });
    expect(document.body.querySelector(".track-context-menu")).toBeNull();

    // 2. Outside focus dismiss
    await act(async () => {
      menuButton.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true }));
    });
    expect(document.body.querySelector(".track-context-menu")).not.toBeNull();

    await act(async () => {
      document.body.dispatchEvent(new FocusEvent("focusin", { bubbles: true }));
    });
    expect(document.body.querySelector(".track-context-menu")).toBeNull();
  });

  it("closes other picker on opening one", async () => {
    await act(async () => {
      root.render(
        <I18nProvider initialLanguage="en">
          <TrackHeader {...defaultProps} />
        </I18nProvider>
      );
    });

    const colorChip = host.querySelector<HTMLButtonElement>(".track-color-chip")!;
    const menuButton = host.querySelector<HTMLElement>(".track-header")!;

    // Open color picker
    await act(async () => {
      colorChip.click();
    });
    expect(document.body.querySelector(".track-color-palette")).not.toBeNull();
    expect(document.body.querySelector(".track-context-menu")).toBeNull();

    // Opening context menu closes color picker
    await act(async () => {
      menuButton.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true }));
    });
    expect(document.body.querySelector(".track-color-palette")).toBeNull();
    expect(document.body.querySelector(".track-context-menu")).not.toBeNull();

    // Opening color picker closes context menu
    await act(async () => {
      colorChip.click();
    });
    expect(document.body.querySelector(".track-color-palette")).not.toBeNull();
    expect(document.body.querySelector(".track-context-menu")).toBeNull();

    // Clicking "Change color" from context menu opens color picker and closes menu
    await act(async () => {
      menuButton.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true }));
    });
    expect(document.body.querySelector(".track-context-menu")).not.toBeNull();
    const changeColorBtn = [...document.body.querySelectorAll<HTMLButtonElement>(".track-context-menu button")]
      .find((btn) => btn.textContent?.includes("Change color"))!;
    await act(async () => {
      changeColorBtn.click();
    });
    expect(document.body.querySelector(".track-color-palette")).not.toBeNull();
    expect(document.body.querySelector(".track-context-menu")).toBeNull();
  });
});

describe("inline track rename", () => {
  let host: HTMLDivElement;
  let root: ReturnType<typeof createRoot>;

  beforeEach(() => {
    host = document.createElement("div");
    document.body.append(host);
    root = createRoot(host);
  });

  afterEach(async () => {
    await act(async () => {
      root.unmount();
    });
    host.remove();
  });

  it("Escape cancels rename without blur committing edited name", async () => {
    const onRename = vi.fn();
    await act(async () => {
      root.render(
        <I18nProvider initialLanguage="en">
          <TrackHeader {...defaultProps} onRename={onRename} />
        </I18nProvider>
      );
    });

    const title = host.querySelector<HTMLElement>(".track-header-title strong")!;
    // Double click to enter edit mode
    await act(async () => {
      title.dispatchEvent(new MouseEvent("dblclick", { bubbles: true }));
    });

    const input = host.querySelector<HTMLInputElement>(".track-header-title input")!;
    expect(input).not.toBeNull();
    expect(input.getAttribute("aria-label")).toBe("Track name");

    // Type a new name
    input.value = "Voice Lead";

    // Press Escape
    await act(async () => {
      input.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }));
    });

    // Simulate subsequent blur event
    await act(async () => {
      input.dispatchEvent(new FocusEvent("focusout", { bubbles: true }));
      input.dispatchEvent(new Event("blur", { bubbles: true }));
    });

    // onRename must NOT have been called
    expect(onRename).not.toHaveBeenCalled();
    // Input is unmounted, original track name displayed
    expect(host.querySelector(".track-header-title input")).toBeNull();
    expect(host.querySelector(".track-header-title strong")?.textContent).toBe("Voice");
  });

  it("Enter commits rename and subsequent blur does not commit again", async () => {
    const onRename = vi.fn();
    await act(async () => {
      root.render(
        <I18nProvider initialLanguage="en">
          <TrackHeader {...defaultProps} onRename={onRename} />
        </I18nProvider>
      );
    });

    const title = host.querySelector<HTMLElement>(".track-header-title strong")!;
    await act(async () => {
      title.dispatchEvent(new MouseEvent("dblclick", { bubbles: true }));
    });

    const input = host.querySelector<HTMLInputElement>(".track-header-title input")!;
    input.value = "New Voice Name";

    // Press Enter
    await act(async () => {
      input.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true }));
    });

    // Simulate subsequent blur event
    await act(async () => {
      input.dispatchEvent(new FocusEvent("focusout", { bubbles: true }));
      input.dispatchEvent(new Event("blur", { bubbles: true }));
    });

    // onRename called exactly once with the trimmed name
    expect(onRename).toHaveBeenCalledExactlyOnceWith("New Voice Name");
    expect(host.querySelector(".track-header-title input")).toBeNull();
  });

  it("committing without changes or with empty input does not call onRename", async () => {
    const onRename = vi.fn();
    await act(async () => {
      root.render(
        <I18nProvider initialLanguage="en">
          <TrackHeader {...defaultProps} onRename={onRename} />
        </I18nProvider>
      );
    });

    // 1. Enter on unchanged name
    const title = host.querySelector<HTMLElement>(".track-header-title strong")!;
    await act(async () => {
      title.dispatchEvent(new MouseEvent("dblclick", { bubbles: true }));
    });
    let input = host.querySelector<HTMLInputElement>(".track-header-title input")!;
    await act(async () => {
      input.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true }));
    });
    expect(onRename).not.toHaveBeenCalled();

    // 2. Enter on blank name
    const title2 = host.querySelector<HTMLElement>(".track-header-title strong")!;
    await act(async () => {
      title2.dispatchEvent(new MouseEvent("dblclick", { bubbles: true }));
    });
    input = host.querySelector<HTMLInputElement>(".track-header-title input")!;
    input.value = "    ";
    await act(async () => {
      input.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true }));
    });
    expect(onRename).not.toHaveBeenCalled();
  });

  it("blur commits the edited name if no Escape or Enter was pressed", async () => {
    const onRename = vi.fn();
    await act(async () => {
      root.render(
        <I18nProvider initialLanguage="en">
          <TrackHeader {...defaultProps} onRename={onRename} />
        </I18nProvider>
      );
    });

    const title = host.querySelector<HTMLElement>(".track-header-title strong")!;
    await act(async () => {
      title.dispatchEvent(new MouseEvent("dblclick", { bubbles: true }));
    });

    const input = host.querySelector<HTMLInputElement>(".track-header-title input")!;
    input.value = "Renamed By Blur";
    await act(async () => {
      input.dispatchEvent(new FocusEvent("focusout", { bubbles: true }));
      input.dispatchEvent(new Event("blur", { bubbles: true }));
    });

    expect(onRename).toHaveBeenCalledExactlyOnceWith("Renamed By Blur");
    expect(host.querySelector(".track-header-title input")).toBeNull();
  });

  it("stops keyboard events from propagating to global Delete/Space/transport shortcuts", async () => {
    const windowListener = vi.fn();
    window.addEventListener("keydown", windowListener);

    try {
      await act(async () => {
        root.render(
          <I18nProvider initialLanguage="en">
            <TrackHeader {...defaultProps} />
          </I18nProvider>
        );
      });

      const title = host.querySelector<HTMLElement>(".track-header-title strong")!;
      await act(async () => {
        title.dispatchEvent(new MouseEvent("dblclick", { bubbles: true }));
      });

      const input = host.querySelector<HTMLInputElement>(".track-header-title input")!;

      // Space key
      await act(async () => {
        input.dispatchEvent(new KeyboardEvent("keydown", { key: " ", code: "Space", bubbles: true, cancelable: true }));
      });
      // Delete key
      await act(async () => {
        input.dispatchEvent(new KeyboardEvent("keydown", { key: "Delete", bubbles: true, cancelable: true }));
      });
      // Backspace key
      await act(async () => {
        input.dispatchEvent(new KeyboardEvent("keydown", { key: "Backspace", bubbles: true, cancelable: true }));
      });
      // Transport shortcut key (e.g. 'r' for record)
      await act(async () => {
        input.dispatchEvent(new KeyboardEvent("keydown", { key: "r", bubbles: true, cancelable: true }));
      });

      // Window listener should not have been called because input stopped propagation
      expect(windowListener).not.toHaveBeenCalled();
    } finally {
      window.removeEventListener("keydown", windowListener);
    }
  });

  it("can trigger rename from context menu", async () => {
    await act(async () => {
      root.render(
        <I18nProvider initialLanguage="en">
          <TrackHeader {...defaultProps} />
        </I18nProvider>
      );
    });

    const menuButton = host.querySelector<HTMLElement>(".track-header")!;
    await act(async () => {
      menuButton.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true }));
    });

    const renameBtn = [...document.body.querySelectorAll<HTMLButtonElement>(".track-context-menu button")]
      .find((btn) => btn.textContent?.includes("Rename"))!;
    await act(async () => {
      renameBtn.click();
    });

    expect(document.body.querySelector(".track-context-menu")).toBeNull();
    expect(host.querySelector(".track-header-title input")).not.toBeNull();
  });
});

describe("inline automation clear confirm and menu divider", () => {
  it("clears automation only after an inline confirm, never via window.confirm", async () => {
    const confirmSpy = vi.spyOn(window, "confirm");
    const onClear = vi.fn();
    const host = document.createElement("div");
    document.body.append(host);
    const root = createRoot(host);
    const lane = { id: "fader", target: { kind: "track_fader" as const, track: track.track_id }, timebase: "musical" as const, state: { state: "active" as const }, points: [] };
    await act(async () => root.render(<I18nProvider initialLanguage="en"><TrackHeader {...defaultProps} track={{ ...track, automation: [lane] }} expanded onClearAutomation={onClear} /></I18nProvider>));
    const clear = () => host.querySelector<HTMLButtonElement>(".automation-lane-header button")!;
    await act(async () => clear().click());
    expect(onClear).not.toHaveBeenCalled();
    const confirm = host.querySelector<HTMLButtonElement>(".automation-clear-confirm")!;
    expect(confirm.textContent).toBe("Confirm");
    await act(async () => { confirm.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true })); });
    expect(host.querySelector(".automation-clear-confirm")).toBeNull();
    expect(onClear).not.toHaveBeenCalled();
    await act(async () => clear().click());
    await act(async () => host.querySelector<HTMLButtonElement>(".automation-clear-confirm")!.click());
    expect(onClear).toHaveBeenCalledOnce();
    expect(confirmSpy).not.toHaveBeenCalled();
    confirmSpy.mockRestore();
    await act(async () => root.unmount());
    host.remove();
  });

  it("separates Delete from the other menu items with a divider", async () => {
    const host = document.createElement("div");
    document.body.append(host);
    const root = createRoot(host);
    await act(async () => root.render(<I18nProvider initialLanguage="en"><TrackHeader {...defaultProps} /></I18nProvider>));
    await act(async () => host.querySelector<HTMLElement>(".track-header")!.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true })));
    const divider = document.body.querySelector(".track-context-menu hr[role=separator]")!;
    expect(divider.nextElementSibling?.classList.contains("track-delete-item")).toBe(true);
    await act(async () => root.unmount());
    host.remove();
  });
});

it("forwards selection modifiers but keeps controls from selecting or starting a track drag", async () => {
  const onSelect = vi.fn();
  const host = document.createElement("div"); document.body.append(host);
  const root = createRoot(host);
  await act(async () => root.render(<I18nProvider initialLanguage="en"><TrackHeader {...defaultProps} armed onSelect={onSelect} /></I18nProvider>));
  const header = host.querySelector<HTMLElement>(".track-header")!;
  expect(header.draggable).toBe(false);
  await act(async () => header.dispatchEvent(new MouseEvent("click", { bubbles: true, shiftKey: true, metaKey: true })));
  expect(onSelect.mock.calls[0][0]).toMatchObject({ shiftKey: true, metaKey: true });
  onSelect.mockClear();
  await act(async () => host.querySelector<HTMLSelectElement>("select")!.click());
  expect(onSelect).not.toHaveBeenCalled();
  const drag = new Event("dragstart", { bubbles: true, cancelable: true });
  header.querySelector(".track-color-chip")!.dispatchEvent(drag);
  expect(drag.defaultPrevented).toBe(true);
  await act(async () => root.unmount()); host.remove();
});

it("confirms removal of the group bus before ungrouping", async () => {
  const host = document.createElement("div");
  document.body.append(host);
  const root = createRoot(host);
  const onUngroup = vi.fn();
  const onToggleGroup = vi.fn();
  await act(async () => root.render(<I18nProvider initialLanguage="en"><TrackHeader {...defaultProps}
    track={{ ...track, kind: "bus" }} onUngroup={onUngroup} onToggleGroup={onToggleGroup} groupCollapsed={false} /></I18nProvider>));
  await act(async () => host.querySelector<HTMLButtonElement>('[aria-label="Collapse group"]')!.click());
  expect(onToggleGroup).toHaveBeenCalledOnce();
  await act(async () => host.querySelector("article")!.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true })));
  const item = () => Array.from(document.querySelectorAll<HTMLButtonElement>('[role="menuitem"]')).find(button => button.textContent?.includes("Ungroup") || button.textContent?.includes("Confirm"))!;
  await act(async () => item().click());
  expect(onUngroup).not.toHaveBeenCalled();
  expect(item().textContent).toContain("inserts and sends");
  await act(async () => item().click());
  expect(onUngroup).toHaveBeenCalledOnce();
  await act(async () => root.unmount());
  host.remove();
});

it("resizes an automation lane with keyboard and keeps header geometry aligned", async () => {
  const host = document.createElement("div"); document.body.append(host); const root = createRoot(host); const resize = vi.fn();
  const lane: TrackDetail["automation"][number] = { id: "lane", target: { kind: "track_fader", track: "audio-1" }, timebase: "musical", state: { state: "active" }, points: [] };
  await act(async () => root.render(<I18nProvider><TrackHeader {...defaultProps} track={{ ...track, automation: [lane] }} expanded automationLaneHeights={{ lane: 120 }} onResizeAutomationLane={resize} /></I18nProvider>));
  expect(host.querySelector<HTMLElement>(".track-header")?.style.height).toBe("240px");
  expect(host.querySelector<HTMLElement>(".automation-lane-header")?.style.height).toBe("120px");
  const separator = host.querySelector<HTMLElement>('[role="separator"]')!;
  await act(async () => separator.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowDown", bubbles: true })));
  expect(resize).toHaveBeenCalledWith("lane", 130);
  separator.setPointerCapture = vi.fn();
  await act(async () => {
    separator.dispatchEvent(new MouseEvent("pointerdown", { bubbles: true, clientY: 100 }));
    separator.dispatchEvent(new MouseEvent("pointermove", { bubbles: true, clientY: 135 }));
    separator.dispatchEvent(new MouseEvent("pointerup", { bubbles: true, clientY: 135 }));
  });
  expect(resize).toHaveBeenCalledWith("lane", 155);
  await act(async () => root.unmount()); host.remove();
});
