// @vitest-environment jsdom
// @ts-expect-error React act environment
globalThis.IS_REACT_ACT_ENVIRONMENT = true;
import React, { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import TrackHeader from "./TrackHeader";
import { I18nProvider } from "../i18n";
import type { TrackDetail } from "../types";

const track: TrackDetail = { track_id: "voice", name: "Voice", kind: "audio", gain_db: 0,
  pan: 0, mute: false, solo: false, effects: [], plugin_health: [], automation: [], clips: [] };
const onRename = vi.fn(), onDelete = vi.fn(), onDuplicate = vi.fn(), onColorChange = vi.fn(), onSelect = vi.fn();
let host: HTMLDivElement, root: ReturnType<typeof createRoot>;
async function renderHeader(busy = false) {
  await act(async () => root.render(<I18nProvider initialLanguage="en"><TrackHeader
    track={track} index={0} selected active gain={0} pan={0} isLast busy={busy}
    onSelect={onSelect} onDuplicate={onDuplicate} onRename={onRename} onDelete={onDelete} onColorChange={onColorChange}
    onMixChange={() => {}} onCommit={() => {}} onCancel={() => {}} onToggle={() => {}} onReorder={() => {}}
    expanded={false} onToggleExpand={() => {}} parameterMetadata={[]} onAddAutomationLane={() => {}} onClearAutomation={() => {}}
  /></I18nProvider>));
}
beforeEach(async () => {
  vi.clearAllMocks();
  host = document.createElement("div"); document.body.append(host); root = createRoot(host);
  await renderHeader();
});
afterEach(async () => { await act(async () => root.unmount()); host.remove(); });
const menu = () => document.body.querySelector<HTMLElement>('.track-context-menu');
const trigger = () => host.querySelector<HTMLElement>('.track-header')!;
async function open() { await act(async () => trigger().dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true }))); }
// jsdom has no mouse focus default. Reproduce WebKit's real order: primary
// pointerdown -> mousedown -> uncancelled ancestor focus -> mouseup -> click.
// Flush the focus-triggered unmount before release, just as the browser does.
async function webkitPress(button: HTMLButtonElement) {
  await act(async () => button.dispatchEvent(new MouseEvent("pointerdown", { bubbles: true, button: 0 })));
  const down = new MouseEvent("mousedown", { bubbles: true, cancelable: true, button: 0 });
  await act(async () => {
    button.dispatchEvent(down);
    if (!down.defaultPrevented) host.querySelector<HTMLElement>('.track-header')!.focus();
  });
  expect(onRename).not.toHaveBeenCalled(); expect(onDelete).not.toHaveBeenCalled();
  expect(onDuplicate).not.toHaveBeenCalled(); expect(onColorChange).not.toHaveBeenCalled();
  await act(async () => {
    if (button.isConnected) {
      button.dispatchEvent(new MouseEvent("mouseup", { bubbles: true, button: 0 }));
      button.click();
    }
  });
}

it.each(["Rename", "Change color", "Duplicate settings only", "Duplicate with clips", "Delete track"])("survives WebKit ancestor focus until primary click: %s", async label => {
  await open();
  const items = [...menu()!.querySelectorAll<HTMLButtonElement>('button')];
  // Match the translated labels supplied by the real component.
  const button = items.find(item => item.textContent?.trim() === label)!;
  expect(button, items.map(item => item.textContent).join(',')).toBeDefined();
  await webkitPress(button);
  if (label === "Rename") {
    const input = host.querySelector<HTMLInputElement>('input[aria-label="Track name"]');
    expect(input).not.toBeNull();
    await act(async () => {
      input!.value = "Renamed";
      input!.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true }));
    });
    expect(onRename).toHaveBeenCalledExactlyOnceWith("Renamed");
  } else if (label === "Change color") expect(document.querySelector('.track-color-palette')).not.toBeNull();
  else if (label.startsWith("Duplicate")) expect(onDuplicate).toHaveBeenCalledExactlyOnceWith(label === "Duplicate with clips");
  else expect(onDelete).toHaveBeenCalledExactlyOnceWith();
  expect(onSelect).not.toHaveBeenCalled();
});

it("keeps a real swatch mounted through WebKit ancestor focus and writes once on click", async () => {
  const chip = host.querySelector<HTMLButtonElement>('.track-color-chip')!;
  await act(async () => { chip.focus(); chip.click(); });
  const swatch = document.querySelector<HTMLButtonElement>('.track-color-palette button')!;
  await webkitPress(swatch);
  expect(onColorChange).toHaveBeenCalledExactlyOnceWith("#c48872");
  expect(document.querySelector('.track-color-palette')).toBeNull();
  expect(document.activeElement).toBe(chip);
});

it("leaves non-primary presses and genuine outside focus/pointer dismissal intact", async () => {
  await open();
  for (const button of [1, 2]) {
    const event = new MouseEvent("mousedown", { bubbles: true, cancelable: true, button });
    await act(async () => menu()!.querySelector('button')!.dispatchEvent(event));
    expect(event.defaultPrevented).toBe(false);
    expect(menu()).not.toBeNull();
  }
  await act(async () => host.querySelector<HTMLElement>('.track-color-chip')!.focus());
  expect(menu()).toBeNull();
  await open();
  await act(async () => document.body.dispatchEvent(new MouseEvent("pointerdown", { bubbles: true })));
  expect(menu()).toBeNull();
  expect(onSelect).not.toHaveBeenCalled(); expect(onDuplicate).not.toHaveBeenCalled();
});

it("retains Arrow/Home/End navigation and Escape trigger focus", async () => {
  await open();
  const buttons = [...menu()!.querySelectorAll<HTMLButtonElement>('button')];
  expect(document.activeElement).toBe(buttons[0]);
  for (const [key, index] of [["End", 4], ["ArrowDown", 0], ["ArrowUp", 4], ["Home", 0]] as const) {
    await act(async () => document.activeElement!.dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true })));
    expect(document.activeElement).toBe(buttons[index]);
  }
  await act(async () => document.activeElement!.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true })));
  expect(menu()).toBeNull(); expect(document.activeElement).toBe(trigger());
  expect(onSelect).not.toHaveBeenCalled(); expect(onDelete).not.toHaveBeenCalled();
});

it.each([[1, 1], [1, 1.25], [1, 1.5], [1.25, 1], [1.5, 1], [1.25, 1.5], [1.5, 1.25]])("portals above a bottom anchor, clamps and rescales client coordinates at root/body zoom %s/%s", async (rootZoom, bodyZoom) => {
  const zoom = rootZoom * bodyZoom;
  document.documentElement.style.zoom = String(rootZoom);
  document.body.style.zoom = String(bodyZoom);
  let anchor = { left: 900, right: 930, top: 730, bottom: 750 };
  const rect = (left: number, top: number, width: number, height: number): DOMRect => new DOMRect(left, top, width, height);
  const measurement = vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockImplementation(function(this: HTMLElement) {
    if (this.classList.contains('track-header')) return rect(anchor.left, anchor.top, 30, 20);
    if (this.classList.contains('track-context-menu')) return rect(0, 0, 160 * zoom, 150 * zoom);
    return rect(0, 0, 0, 0);
  });
  try {
    await act(async () => trigger().dispatchEvent(new KeyboardEvent('keydown', { key: 'ContextMenu', bubbles: true, cancelable: true })));
    const popup = menu()!;
    expect(popup.parentElement).toBe(document.body);
    expect(popup.style.position).toBe('fixed');
    expect(Number.parseFloat(popup.style.left) * zoom).toBeCloseTo(anchor.right - 160 * zoom);
    expect(Number.parseFloat(popup.style.top) * zoom).toBeCloseTo(anchor.top - 150 * zoom - 4);
    expect(Number.parseFloat(popup.style.maxHeight) * zoom).toBeCloseTo(window.innerHeight - 16);
    expect(popup.style.overflowY).toBe('auto');
    anchor = { left: 0, right: 30, top: 20, bottom: 40 };
    await act(async () => window.dispatchEvent(new Event('resize')));
    expect(Number.parseFloat(popup.style.left) * zoom).toBeCloseTo(8);
    expect(Number.parseFloat(popup.style.top) * zoom).toBeCloseTo(44);
    anchor.top = 30; anchor.bottom = 50;
    await act(async () => document.dispatchEvent(new Event('scroll')));
    expect(Number.parseFloat(popup.style.top) * zoom).toBeCloseTo(54);
  } finally { measurement.mockRestore(); document.body.style.zoom = ''; document.documentElement.style.zoom = ''; }
});

it.each([false, true])("dismisses a body-portaled menu on Tab without cancelling native focus traversal (shift=%s)", async shiftKey => {
  await open();
  const event = new KeyboardEvent('keydown', { key: 'Tab', shiftKey, bubbles: true, cancelable: true });
  await act(async () => document.activeElement!.dispatchEvent(event));
  expect(menu()).toBeNull();
  expect(event.defaultPrevented).toBe(false);
  expect(onRename).not.toHaveBeenCalled(); expect(onDuplicate).not.toHaveBeenCalled();
});

it("keeps busy Duplicate disabled and skips it while navigating", async () => {
  await renderHeader(true); await open();
  const items = [...menu()!.querySelectorAll<HTMLButtonElement>('button')];
  expect(items[2].disabled).toBe(true);
  expect(items[3].disabled).toBe(true);
  await webkitPress(items[2]);
  expect(onDuplicate).not.toHaveBeenCalled(); expect(menu()).not.toBeNull();
  for (let i = 0; i < 2; i++) {
    await act(async () => document.activeElement!.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowDown', bubbles: true, cancelable: true })));
  }
  expect(document.activeElement).toBe(items.find(item => item.textContent === "Delete track"));
  expect(onSelect).not.toHaveBeenCalled();
});

it("retains swatch non-primary defaults and outside focus dismissal", async () => {
  const chip = host.querySelector<HTMLButtonElement>('.track-color-chip')!;
  await act(async () => { chip.focus(); chip.click(); });
  for (const button of [1, 2]) {
    const event = new MouseEvent('mousedown', { button, bubbles: true, cancelable: true });
    await act(async () => document.querySelector('.track-color-palette button')!.dispatchEvent(event));
    expect(event.defaultPrevented).toBe(false);
  }
  await act(async () => host.querySelector<HTMLElement>('.track-header')!.focus());
  expect(document.querySelector('.track-color-palette')).toBeNull();
  expect(onColorChange).not.toHaveBeenCalled();
});

it.each([[1, 1.5], [1.5, 1], [1.25, 1.5]])("limits a portaled menu to a short narrow viewport at root/body zoom %s/%s and leaves its own scroll alone", async (rootZoom, bodyZoom) => {
  const zoom = rootZoom * bodyZoom;
  const width = vi.spyOn(window, 'innerWidth', 'get').mockReturnValue(160);
  const height = vi.spyOn(window, 'innerHeight', 'get').mockReturnValue(100);
  document.documentElement.style.zoom = String(rootZoom);
  document.body.style.zoom = String(bodyZoom);
  const measurement = vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockImplementation(function(this: HTMLElement) {
    if (this.classList.contains('track-header')) return new DOMRect(130, 60, 20, 20);
    if (this.classList.contains('track-context-menu')) return new DOMRect(0, 0, 144, 84);
    return new DOMRect();
  });
  try {
    await open();
    const popup = menu()!;
    expect(Number.parseFloat(popup.style.top) * zoom).toBe(8);
    expect(Number.parseFloat(popup.style.left) * zoom).toBe(8);
    expect(Number.parseFloat(popup.style.maxHeight) * zoom).toBe(84);
    expect(Number.parseFloat(popup.style.maxWidth) * zoom).toBe(144);
    measurement.mockClear();
    await act(async () => popup.dispatchEvent(new Event('scroll', { bubbles: true })));
    expect(measurement).not.toHaveBeenCalled(); expect(menu()).toBe(popup);
  } finally { measurement.mockRestore(); width.mockRestore(); height.mockRestore(); document.body.style.zoom = ''; document.documentElement.style.zoom = ''; }
});

it.each([[1, 1], [1, 1.25], [1, 1.5], [1.25, 1], [1.5, 1], [1.25, 1.5], [1.5, 1.25]])("keeps the real color palette above a bottom trigger at root/body zoom %s/%s", async (rootZoom, bodyZoom) => {
  const zoom = rootZoom * bodyZoom;
  document.documentElement.style.zoom = String(rootZoom);
  document.body.style.zoom = String(bodyZoom);
  const measurement = vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockImplementation(function(this: HTMLElement) {
    if (this.classList.contains('track-color-chip')) return new DOMRect(900, 740, 12, 12);
    if (this.classList.contains('track-color-palette')) return new DOMRect(0, 0, 86 * zoom, 46 * zoom);
    return new DOMRect();
  });
  try {
    const chip = host.querySelector<HTMLButtonElement>('.track-color-chip')!;
    await act(async () => chip.click());
    const palette = document.body.querySelector<HTMLElement>('.track-color-palette')!;
    expect(palette.parentElement).toBe(document.body);
    expect(palette.style.position).toBe('fixed');
    expect(Number.parseFloat(palette.style.left) * zoom).toBeCloseTo(Math.min(900, window.innerWidth - 86 * zoom - 8));
    expect(Number.parseFloat(palette.style.top) * zoom).toBeCloseTo(740 - 46 * zoom - 4);
    await webkitPress(palette.querySelector<HTMLButtonElement>('button')!);
    expect(onColorChange).toHaveBeenCalledExactlyOnceWith('#c48872');
  } finally { measurement.mockRestore(); document.body.style.zoom = ''; document.documentElement.style.zoom = ''; }
});

it("preserves native palette Tab order across the body portal", async () => {
  const chip = host.querySelector<HTMLButtonElement>('.track-color-chip')!;
  await act(async () => { chip.focus(); chip.click(); });
  const swatches = [...document.querySelectorAll<HTMLButtonElement>('.track-color-palette button')];
  const enter = new KeyboardEvent('keydown', { key: 'Tab', bubbles: true, cancelable: true });
  await act(async () => chip.dispatchEvent(enter));
  expect(document.activeElement).toBe(swatches[0]);
  const back = new KeyboardEvent('keydown', { key: 'Tab', shiftKey: true, bubbles: true, cancelable: true });
  await act(async () => swatches[0].dispatchEvent(back));
  expect(document.activeElement).toBe(chip);
  expect(document.querySelector('.track-color-palette')).not.toBeNull();
  const leave = new KeyboardEvent('keydown', { key: 'Tab', bubbles: true, cancelable: true });
  await act(async () => { swatches.at(-1)!.focus(); swatches.at(-1)!.dispatchEvent(leave); });
  expect(leave.defaultPrevented).toBe(false);
  expect(document.querySelector('.track-color-palette')).toBeNull();
  expect(onColorChange).not.toHaveBeenCalled();
});

it("retains keyboard focus when WebKit presses a disabled item without mousedown", async () => {
  await renderHeader(true); await open();
  const items = [...menu()!.querySelectorAll<HTMLButtonElement>('button')];
  const pointer = new MouseEvent('pointerdown', { button: 0, bubbles: true, cancelable: true });
  await act(async () => {
    items[2].dispatchEvent(pointer);
    // WebKit disabled buttons emit pointerdown, focusout to body, pointerup;
    // there is no mousedown for the normal menu focus guard to cancel.
    if (!pointer.defaultPrevented) (document.activeElement as HTMLElement).blur();
  });
  for (const key of ['Home', 'ArrowDown', 'ArrowDown']) {
    await act(async () => document.activeElement!.dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true })));
  }
  expect(document.activeElement).toBe(items.find(item => item.textContent === "Delete track"));
  expect(onDuplicate).not.toHaveBeenCalled(); expect(menu()).not.toBeNull();
});
