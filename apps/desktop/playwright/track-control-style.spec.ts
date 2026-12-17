/// <reference types="node" />
import { expect, test, type Locator } from "@playwright/test";
import { mkdir, writeFile } from "node:fs/promises";
import { installTauriFixture } from "./tauriFixture";
import type { TrackDetail } from "../src/types";

// Real production React/CSS in Chromium; only the Tauri IPC boundary is mocked.
test.use({ launchOptions: { args: ["--use-angle=swiftshader", "--enable-unsafe-swiftshader"] } });
const tracks: TrackDetail[] = (["audio", "midi", "bus", "master"] as const).map(kind => ({
  track_id: kind, name: kind, kind, gain_db: 0, pan: 0, mute: false, solo: false,
  effects: [], plugin_health: [], automation: [], clips: [],
}));

async function metrics(buttons: Locator) {
  return buttons.evaluateAll(nodes => nodes.map(node => {
    const e = node as HTMLButtonElement;
    const s = getComputedStyle(e), r = e.getBoundingClientRect();
    const range = document.createRange(); range.selectNodeContents(e);
    const glyph = range.getBoundingClientRect();
    return {
      label: e.getAttribute("aria-label"), text: e.textContent, className: e.className,
      family: s.fontFamily, size: s.fontSize, weight: s.fontWeight, lineHeight: s.lineHeight,
      padding: s.padding, color: s.color, background: s.backgroundColor,
      rect: { x: r.x, y: r.y, width: r.width, height: r.height },
      glyph: { x: glyph.x, y: glyph.y, width: glyph.width, height: glyph.height },
      pressed: e.getAttribute("aria-pressed"), disabled: e.disabled,
    };
  }));
}

for (const width of [1440, 1000]) {
  test(`nested header buttons share typography and hitboxes at ${width}px (mocked IPC)`, async ({ page }, info) => {
    await page.setViewportSize({ width, height: 1100 });
    await installTauriFixture(page, { tracks });
    await page.goto("/");
    await expect(page.locator(".track-channel-controls-header")).toHaveCount(4);
    const headers = page.locator(".track-channel-controls-header");
    const before = await metrics(headers.locator(":scope > button, :scope > .channel-buttons > button"));
    const dir = process.env.FLOAT_CONTROL_EVIDENCE ?? info.outputDir;
    await mkdir(dir, { recursive: true });
    await writeFile(`${dir}/header-${width}.json`, JSON.stringify({ boundary: "mocked Tauri IPC / real React and CSS / Chromium", buttons: before }, null, 2));
    await page.screenshot({ path: `${dir}/header-${width}.png`, fullPage: true });

    for (const header of await headers.all()) {
      // M/S deliberately live below a display:contents wrapper; A/record do not.
      await expect(header.locator(".channel-buttons > button")).toHaveCount(2);
      const rows = await metrics(header.locator(":scope > button, :scope > .channel-buttons > button"));
      const reference = rows.find(row => row.text === "M")!;
      // Without an arm button (bus/master) the A button takes the whole second pair slot.
      const soloA = rows.length === 3;
      for (const row of rows) {
        expect.soft({ family: row.family, size: row.size, weight: row.weight, lineHeight: row.lineHeight }, row.label ?? "button").toEqual({ family: reference.family, size: reference.size, weight: reference.weight, lineHeight: reference.lineHeight });
        // The automation toggle is an icon now; identify it by its accessible name.
        const isAutomation = /Automation/.test(row.label ?? "");
        const width = soloA && isAutomation ? reference.rect.width * 2 : reference.rect.width;
        expect.soft({ width: row.rect.width, height: row.rect.height }, row.label ?? "button").toEqual({ width, height: reference.rect.height });
        expect.soft(row.glyph.x).toBeGreaterThanOrEqual(row.rect.x);
        expect.soft(row.glyph.y).toBeGreaterThanOrEqual(row.rect.y);
        expect.soft(row.glyph.x + row.glyph.width).toBeLessThanOrEqual(row.rect.x + row.rect.width);
        expect.soft(row.glyph.y + row.glyph.height).toBeLessThanOrEqual(row.rect.y + row.rect.height);
      }
      const rects = rows.map(row => row.rect);
      for (let i = 1; i < rects.length; i++) expect.soft(rects[i].x).toBeGreaterThanOrEqual(rects[i - 1].x + rects[i - 1].width);
      const parent = await header.boundingBox();
      for (const rect of rects) expect.soft(rect.x + rect.width).toBeLessThanOrEqual(parent!.x + parent!.width);
      for (const button of await header.locator(":scope > button, :scope > .channel-buttons > button").all()) {
        await expect(button).toHaveAttribute("aria-pressed", /true|false/);
        await button.hover();
        await button.focus();
        const label = await button.getAttribute("aria-label");
        const before = rows.find(row => row.label === label);
        const focused = (await metrics(button))[0];
        expect(focused.rect.width).toBe(before ? before.rect.width : reference.rect.width);
        expect(focused.rect.height).toBe(reference.rect.height);
      }
    }
    await expect(headers.locator(".record-arm svg")).toHaveCount(2);
    // The input source is shown only for the armed track; nothing is armed here.
    await expect(headers.locator("select.track-input-select")).toHaveCount(0);
    await expect(headers.locator(".knob-control")).toHaveCount(8);
    // The in-place pan entry stays inside the header and clear of the button pairs.
    const first = headers.first();
    await first.locator(".knob-control:not(.fader) input.knob").dblclick();
    const entry = await first.evaluate(el => {
      const e = el.querySelector(".knob-value-input")!.getBoundingClientRect(), h = el.closest(".track-header")!.getBoundingClientRect();
      const right = Math.max(...[...el.querySelectorAll(".track-channel-button")].map(b => b.getBoundingClientRect().right));
      return { left: e.left, right: e.right, headerLeft: h.left, headerRight: h.right, buttonsRight: right };
    });
    expect(entry.left).toBeGreaterThanOrEqual(entry.buttonsRight - 0.5);
    expect(entry.right).toBeLessThanOrEqual(entry.headerRight);
    await page.keyboard.press("Escape");
    await page.evaluate(async () => { const m = await import("/src/meteringStore.ts"); m.updateMetering({ tracks: { audio: [0.5, 0.4], midi: [0.3, 0.3], bus: [0.2, 0.2], master: [0.1, 0.1] } }); });
    await expect(headers.locator(".peak-meter.decorative")).toHaveCount(4);
    // The pan dial is 28px, its hit area matches the drawn dial, and it sits centred
    // across the two control rows; the fader ends where the button pairs end.
    for (const header of await headers.all()) {
      const g = await header.evaluate(el => {
        const r = (s: string) => el.querySelector(s)!.getBoundingClientRect();
        const dial = r(".knob-control:not(.fader) .knob-body"), hit = r(".knob-control:not(.fader) input.knob");
        const fader = r(".knob-control.fader .knob-body"), controls = el.getBoundingClientRect();
        const buttons = [...el.querySelectorAll(".track-channel-button")].map(b => b.getBoundingClientRect());
        const bars = [...el.querySelectorAll(".knob-control.fader .peak-meter.decorative i")].map(b => b.getBoundingClientRect());
        const meter = { top: Math.min(...bars.map(b => b.top)), bottom: Math.max(...bars.map(b => b.bottom)) };
        const holdRows = [...el.querySelectorAll(".knob-control.fader .peak-meter-hold")].map(h => { const b = h.getBoundingClientRect(); return [b.top, b.bottom]; });
        const barRows = bars.map(b => [b.top, b.bottom]);
        const thumb = r(".knob-control.fader .knob-thumb");
        return { holdRows, barRows, meterGap: [meter.top - fader.top, fader.bottom - meter.bottom], thumbGap: [thumb.top - fader.top, fader.bottom - thumb.bottom], dial: [dial.width, dial.height], hit: [hit.width, hit.height], dialMid: dial.top + dial.height / 2, rowsMid: controls.top + controls.height / 2,
          faderRight: fader.right, buttonsRight: Math.max(...buttons.map(b => b.right)) };
      });
      // Meter bars and thumb are vertically centred in the fader track.
      expect(Math.abs(g.meterGap[0] - g.meterGap[1])).toBeLessThanOrEqual(0.5);
      // One yellow held-peak marker per channel, each on its own bar.
      expect(g.holdRows).toEqual(g.barRows);
      expect(Math.abs(g.thumbGap[0] - g.thumbGap[1])).toBeLessThanOrEqual(0.5);
      expect(g.dial).toEqual([28, 28]);
      expect(g.hit).toEqual([28, 28]);
      expect(Math.abs(g.dialMid - g.rowsMid)).toBeLessThanOrEqual(1);
      expect(Math.abs(g.faderRight - g.buttonsRight)).toBeLessThanOrEqual(0.5);
    }
  });
}
