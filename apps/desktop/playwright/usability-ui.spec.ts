import { expect, test, type Page } from "@playwright/test";
import { installTauriFixture } from "./tauriFixture";
import type { TrackDetail } from "../src/types";
import { stripDbToUnit } from "../src/components/dbMapping";

const SHOTS = process.env.USABILITY_SHOTS ?? "../../tmp/usability-ui/screens";
test.use({ launchOptions: { args: ["--use-angle=swiftshader", "--enable-unsafe-swiftshader"] } });

const track = (id: string, name: string, kind: TrackDetail["kind"] = "audio"): TrackDetail => ({
  track_id: id, name, kind, gain_db: 0, pan: 0, mute: false, solo: false, effects: [], plugin_health: [], automation: [], clips: [],
});
async function scrollToFader(page: Page) {
  const bank = page.locator(".mixer-strips");
  const strip = bank.locator(".channel-strip").first();
  const header = strip.locator(".strip-header");
  await expect(header).toBeInViewport();
  const before = (await header.boundingBox())!;
  expect((await strip.boundingBox())!.width).toBe(98);
  // Wheel over the sticky header, not a dial or the fader (which edit values).
  await header.hover();
  await page.mouse.wheel(0, await bank.evaluate(el => el.scrollHeight));
  await expect.poll(() => bank.evaluate(el =>
    el.scrollTop > 0 && el.scrollHeight - el.clientHeight - el.scrollTop <= 1,
  )).toBe(true);
  expect((await header.boundingBox())!.y).toBeCloseTo(before.y, 0);
  // The fixed travel and recording rows no longer fit together in a short dock.
  await expect(strip.locator(".channel-buttons")).toBeInViewport({ ratio: 1 });
  await strip.locator(".fader-travel").evaluate(el => {
    const bank = el.closest(".mixer-strips")!;
    const header = bank.querySelector(".strip-header")!;
    const overlap = header.getBoundingClientRect().bottom + 10 - el.getBoundingClientRect().top;
    if (overlap > 0) bank.scrollTop -= overlap;
  });
  return strip;
}

const tracks = [
  track("a", "Drums"), track("b", "A Track Name That Is Much Longer Than The Mixer Strip Can Possibly Show", "midi"),
  track("c", "Bass", "midi"), track("m", "Master", "master"),
];

for (const size of [{ width: 1280, height: 800 }, { width: 1920, height: 1200 }]) {
  test(`mixer fader dB scale is visible, mapped to dbMapping, and never blocks the fader @${size.width}x${size.height}`, async ({ page }, testInfo) => {
    await page.setViewportSize(size);
    await installTauriFixture(page, { tracks });
    await page.goto("/");
    await page.getByRole("tab", { name: "Mixer", exact: true }).click();
    const strip = await scrollToFader(page);
    const ticks = strip.locator(".fader-scale i");
    const expected = ["+6", "+3", "0", "-3", "-6", "-10", "-15", "-20", "-30", "-40", "−∞"];
    await expect(ticks).toHaveText(expected);
    // Geometry: every tick is inside the fader travel's vertical span and visible.
    const geo = await strip.evaluate(node => {
      const scale = node.querySelector<HTMLElement>(".fader-scale")!.getBoundingClientRect();
      const travel = node.querySelector<HTMLElement>(".fader-travel")!.getBoundingClientRect();
      return {
        scale: { top: scale.top, bottom: scale.bottom, left: scale.left, right: scale.right, width: scale.width, height: scale.height },
        travel: { top: travel.top, bottom: travel.bottom, left: travel.left, right: travel.right },
        controlHeight: node.querySelector<HTMLElement>(".fader-control")!.getBoundingClientRect().height,
        ticks: Array.from(node.querySelectorAll<HTMLElement>(".fader-scale i")).map(el => {
          const r = el.getBoundingClientRect(); const cs = getComputedStyle(el);
          return { text: el.textContent, top: r.top, bottom: r.bottom, left: r.left, right: r.right, fontSize: cs.fontSize, opacity: cs.opacity, visibility: cs.visibility, display: cs.display, pointerEvents: cs.pointerEvents, color: cs.color };
        }),
      };
    });
    await testInfo.attach("scale-geometry", { body: JSON.stringify(geo, null, 2), contentType: "application/json" });
    const visible = geo.ticks.filter(tick => tick.display !== "none");
    expect(geo.controlHeight).toBe(243);
    expect(geo.scale.top).toBeCloseTo(geo.travel.top, 0);
    expect(geo.scale.bottom).toBeCloseTo(geo.travel.bottom, 0);
    expect(visible.map(tick => tick.text)).toEqual(expected);
    const db = [6, 3, 0, -3, -6, -10, -15, -20, -30, -40, -90];
    for (const [index, tick] of visible.entries()) {
      expect(tick.visibility).toBe("visible");
      expect(Number(tick.opacity)).toBeGreaterThan(0.5);
      expect(Number.parseFloat(tick.fontSize)).toBeGreaterThanOrEqual(9);
      expect(tick.top).toBeGreaterThanOrEqual(geo.scale.top - 8);
      expect(tick.bottom).toBeLessThanOrEqual(geo.scale.bottom + 8);
      expect(tick.right).toBeLessThanOrEqual(geo.travel.right - 18); // thumb clears labels
      expect(tick.pointerEvents).toBe("none");
      expect(Math.abs((tick.top + tick.bottom) / 2 - (geo.scale.bottom - stripDbToUnit(db[index]) * geo.scale.height))).toBeLessThan(1);
    }
    for (let i = 1; i < visible.length; i++) expect(visible[i].top).toBeGreaterThanOrEqual(visible[i - 1].bottom);
    // With the scale scrolled into view, the sticky header must not cover it.
    const clip = await strip.evaluate(node => {
      const box = node.closest<HTMLElement>(".mixer-strips")!;
      const c = box.getBoundingClientRect();
      const rect = (sel: string) => { const r = node.querySelector<HTMLElement>(sel)!.getBoundingClientRect(); return { top: r.top, bottom: r.bottom }; };
      return {
        container: { top: c.top, bottom: c.bottom }, scrollTop: box.scrollTop, scrollable: box.scrollHeight > box.clientHeight + 1,
        viewport: window.innerHeight,
        header: rect(".strip-header"), travel: rect(".fader-travel"), readout: rect(".fader-value"),
        name: rect(":scope > .strip-header > .strip-name"), buttons: rect(".channel-buttons"),
      };
    });
    await testInfo.attach("clip-geometry", { body: JSON.stringify(clip, null, 2), contentType: "application/json" });
    for (const part of [clip.travel, clip.readout, clip.name]) {
      expect(part.top).toBeGreaterThanOrEqual(clip.container.top - 1);
      expect(part.bottom).toBeLessThanOrEqual(Math.min(clip.container.bottom, clip.viewport) + 1);
    }
    for (const tick of visible) {
      expect(tick.top).toBeGreaterThanOrEqual(clip.container.top);
      expect(tick.bottom).toBeLessThanOrEqual(Math.min(clip.container.bottom, clip.viewport));
    }
    expect(clip.scrollable).toBe(true);
    expect(clip.travel.top).toBeGreaterThanOrEqual(clip.header.bottom);
    expect(visible[0].top).toBeGreaterThanOrEqual(clip.header.bottom);
    await page.screenshot({ path: `${SHOTS}/mixer-${size.width}x${size.height}.png` });
    // The readout above the scale can sit behind the sticky name in the short dock.
    // Scroll back one notch, then click its actual center without locator auto-scroll.
    const readout = strip.locator(".fader-value");
    await strip.locator(".strip-header").hover();
    await page.mouse.wheel(0, -40);
    await expect.poll(async () => (await readout.boundingBox())!.y).toBeGreaterThan(clip.readout.top);
    const value = (await readout.boundingBox())!;
    expect(value.y).toBeGreaterThanOrEqual(clip.header.bottom);
    expect(value.y + value.height).toBeLessThanOrEqual(clip.container.bottom);
    await page.mouse.click(value.x + value.width / 2, value.y + value.height / 2);
    await expect(strip.locator(".fader-value-input")).toBeFocused();
    await page.keyboard.press("Escape");
    await expect(readout).toHaveText("0.0 dB");
    await strip.screenshot({ path: `${SHOTS}/mixer-strip-${size.width}x${size.height}.png` });
  });
}

for (const size of [{ width: 1280, height: 800 }, { width: 1920, height: 1200 }]) {
  test(`mixer fader physical pointer reaches max, 0 dB and min @${size.width}`, async ({ page }) => {
    await page.setViewportSize(size);
    await installTauriFixture(page, { tracks });
    await page.addInitScript(() => {
      (window as unknown as { __vol: number[] }).__vol = [];
      const w = window as unknown as { __TAURI_INTERNALS__: { invoke: (c: string, a: { batch?: { commands: { kind: string; payload: { value: { type: string; value: number } } }[] } }) => Promise<unknown> } };
      const original = w.__TAURI_INTERNALS__.invoke;
      w.__TAURI_INTERNALS__.invoke = async (cmd, args) => {
        for (const c of args?.batch?.commands ?? []) if (c.kind === "set_track_param" && c.payload.value.type === "volume") (window as unknown as { __vol: number[] }).__vol.push(c.payload.value.value);
        return original(cmd, args);
      };
    });
    await page.goto("/");
    await page.getByRole("tab", { name: "Mixer", exact: true }).click();
    const strip = await scrollToFader(page);
    const travel = strip.locator(".fader-travel");
    const read = async () => page.evaluate(() => (window as unknown as { __vol: number[] }).__vol.slice());
    const b = (await travel.boundingBox())!;
    // 目盛りの上は操作領域ではないので、レールとつまみの列（つまみの中心x）を押す。
    const thumbBox = (await travel.locator("span").boundingBox())!;
    const x = thumbBox.x + thumbBox.width / 2;
    // Hit test: the travel's top and bottom pixels belong to the travel, not to a covering element.
    for (const y of [b.y + 1, b.y + b.height - 2]) {
      expect(await travel.evaluate((el, point) => el.contains(document.elementFromPoint(point.x, point.y)), { x, y })).toBe(true);
    }
    await page.mouse.click(x, b.y + 1);
    await page.mouse.click(x, b.y + b.height - 2);
    const zeroTick = strip.locator(".fader-scale i", { hasText: /^0$/ });
    const zb = (await zeroTick.boundingBox())!;
    await page.mouse.click(x, zb.y + zb.height / 2);
    // A plain click on the travel commits once the double-click interval has passed.
    await expect.poll(async () => (await read()).length).toBe(3);
    const vols = await read();
    expect(vols[0]).toBeGreaterThan(5);
    expect(vols[1]).toBeLessThan(-80);
    expect(Math.abs(vols[2])).toBeLessThanOrEqual(1);
    // 目盛りの文字の上でのホイールはフェーダーを動かさない（ミキサーのスクロールに渡す）。
    const settled = await travel.getAttribute("aria-valuenow");
    await page.mouse.move(zb.x + zb.width / 2, zb.y + zb.height / 2);
    await page.mouse.wheel(0, -120);
    await page.waitForTimeout(300);
    await expect(travel).toHaveAttribute("aria-valuenow", settled!);
    expect((await read()).length).toBe(3);
  });
}

test.describe("track reorder by pointer on the dedicated handle", () => {
  const three = [track("a", "A"), track("b", "B"), track("c", "C")];
  const setup = async (page: import("@playwright/test").Page) => {
    await page.setViewportSize({ width: 1920, height: 1200 });
    await installTauriFixture(page, { tracks: three });
    await page.addInitScript(() => {
      const w = window as unknown as { __reorders: unknown[]; __TAURI_INTERNALS__: { invoke: (c: string, a: { batch?: { commands: { kind: string; payload: unknown }[] } }) => Promise<unknown> } };
      w.__reorders = [];
      const original = w.__TAURI_INTERNALS__.invoke;
      w.__TAURI_INTERNALS__.invoke = async (cmd, args) => {
        for (const c of args?.batch?.commands ?? []) if (c.kind === "reorder_track") w.__reorders.push(c.payload);
        return original(cmd, args);
      };
    });
    await page.goto("/");
    await expect(page.locator(".track-header")).toHaveCount(3);
  };
  const reorders = (page: import("@playwright/test").Page) => page.evaluate(() => (window as unknown as { __reorders: unknown[] }).__reorders.slice());
  const centre = async (page: import("@playwright/test").Page, selector: string, n: number) => { const b = (await page.locator(selector).nth(n).boundingBox())!; return { x: b.x + b.width / 2, y: b.y + b.height / 2 }; };

  test("release over another header sends one reorder and keeps the existing selection", async ({ page }) => {
    await setup(page);
    await page.locator(".track-header").nth(1).locator("strong").first().click();
    await expect(page.locator(".track-header").nth(1)).toHaveAttribute("aria-current", "true");
    const from = await centre(page, ".track-header-title strong", 0);
    const to = await centre(page, ".track-header", 2);
    await page.mouse.move(from.x, from.y); await page.mouse.down();
    await page.mouse.move(from.x, from.y + 20, { steps: 4 }); await page.mouse.move(from.x, to.y, { steps: 12 });
    await expect(page.locator(".track-header.reorder-target")).toHaveCount(1);
    await page.mouse.up();
    await page.waitForTimeout(150);
    expect(await reorders(page)).toEqual([{ track: "a", to_index: 2 }]);
    await expect(page.locator(".track-header[aria-current='true'] strong").first()).toHaveText("B");
  });
  test("press without move, Escape and cancel-by-leaving-before-threshold send nothing", async ({ page }) => {
    await setup(page);
    const from = await centre(page, ".track-header-title strong", 0);
    const to = await centre(page, ".track-header", 2);
    await page.mouse.move(from.x, from.y); await page.mouse.down(); await page.mouse.up();
    await page.mouse.move(from.x, from.y); await page.mouse.down(); await page.mouse.move(from.x, to.y, { steps: 10 });
    await page.keyboard.press("Escape"); await page.mouse.up();
    await page.waitForTimeout(150);
    expect(await reorders(page)).toEqual([]);
    await expect(page.locator(".track-header.reordering, .track-header.reorder-target")).toHaveCount(0);
  });
});

test.describe("physical Space ownership in the main window", () => {
  const setup = async (page: import("@playwright/test").Page) => {
    await installTauriFixture(page, { tracks: [track("a", "A")] });
    await page.addInitScript(() => {
      const w = window as unknown as { __transport: string[]; __TAURI_INTERNALS__: { invoke: (c: string, a: { action?: { action: string } }) => Promise<unknown> } };
      w.__transport = [];
      const original = w.__TAURI_INTERNALS__.invoke;
      w.__TAURI_INTERNALS__.invoke = async (cmd, args) => { if (cmd === "transport_toggle") w.__transport.push((args as unknown as { requestId?: string })?.requestId ?? "?"); return original(cmd, args); };
    });
    await page.goto("/");
    await expect(page.locator(".app-shell")).toBeVisible();
  };
  const calls = (page: import("@playwright/test").Page) => page.evaluate(() => (window as unknown as { __transport: string[] }).__transport.slice());

  test("two fast presses toggle twice; a child stopPropagation does not hide Space; focused buttons are not activated", async ({ page }) => {
    await setup(page);
    await page.evaluate(() => {
      const el = document.createElement("div"); el.id = "stopper"; el.tabIndex = 0; el.addEventListener("keydown", e => e.stopPropagation()); document.body.append(el);
      const b = document.createElement("button"); b.id = "probe-button"; b.textContent = "x"; (window as unknown as { __clicks: number }).__clicks = 0; b.addEventListener("click", () => { (window as unknown as { __clicks: number }).__clicks++; }); document.body.append(b);
    });
    await page.locator("#stopper").focus();
    await page.keyboard.press("Space"); await page.keyboard.press("Space");
    await expect.poll(() => calls(page)).toHaveLength(2);
    await page.locator("#probe-button").focus();
    await page.keyboard.press("Space");
    await expect.poll(() => calls(page)).toHaveLength(3);
    expect(await page.evaluate(() => (window as unknown as { __clicks: number }).__clicks)).toBe(0);
  });
  test("data-space-owner elements and text fields keep their own Space", async ({ page }) => {
    await setup(page);
    await page.evaluate(() => {
      const b = document.createElement("button"); b.id = "owner"; b.setAttribute("data-space-owner", ""); document.body.append(b);
      const t = document.createElement("textarea"); t.id = "txt"; document.body.append(t);
    });
    await page.locator("#owner").focus(); await page.keyboard.press("Space");
    await page.locator("#txt").focus(); await page.keyboard.type("a b");
    expect(await page.locator("#txt").inputValue()).toBe("a b");
    expect(await calls(page)).toEqual([]);
  });
});

test.describe("reorder drop validity under page zoom (physical pointer)", () => {
  for (const zoom of [0.8, 1, 1.25]) {
    test(`outside the header list never reorders; inside still does @zoom ${zoom}`, async ({ page }) => {
      await page.setViewportSize({ width: 1920, height: 1200 });
      await installTauriFixture(page, { tracks: [track("a", "A"), track("b", "B"), track("c", "C")] });
      await page.addInitScript(() => {
        const w = window as unknown as { __reorders: unknown[]; __TAURI_INTERNALS__: { invoke: (c: string, a: { batch?: { commands: { kind: string; payload: unknown }[] } }) => Promise<unknown> } };
        w.__reorders = [];
        const original = w.__TAURI_INTERNALS__.invoke;
        w.__TAURI_INTERNALS__.invoke = async (cmd, args) => {
          for (const c of args?.batch?.commands ?? []) if (c.kind === "reorder_track") w.__reorders.push(c.payload);
          return original(cmd, args);
        };
      });
      await page.goto("/");
      await expect(page.locator(".track-header")).toHaveCount(3);
      await page.evaluate(z => { document.documentElement.style.zoom = String(z); }, zoom);
      const reorders = () => page.evaluate(() => (window as unknown as { __reorders: unknown[] }).__reorders.length);
      const handle = (await page.locator(".track-header-title strong").first().boundingBox())!;
      const list = (await page.locator(".track-header").first().evaluate(el => { const r = el.parentElement!.getBoundingClientRect(); return { left: r.left, right: r.right, top: r.top, bottom: r.bottom }; }));
      const third = (await page.locator(".track-header").nth(2).boundingBox())!;
      const sx = handle.x + handle.width / 2, sy = handle.y + handle.height / 2;
      // beside the list (timeline/canvas) at another header's Y, then below the list
      for (const [x, y] of [[list.right + 40, third.y + third.height / 2], [sx, list.bottom + 30]]) {
        await page.mouse.move(sx, sy); await page.mouse.down();
        await page.mouse.move(sx, sy + 12, { steps: 3 }); await page.mouse.move(x, y, { steps: 10 });
        await expect(page.locator(".track-header.reorder-target")).toHaveCount(0);
        await page.mouse.up();
        await page.waitForTimeout(100);
      }
      expect(await reorders()).toBe(0);
      await page.mouse.move(sx, sy); await page.mouse.down();
      await page.mouse.move(sx, sy + 12, { steps: 3 }); await page.mouse.move(sx, third.y + third.height / 2, { steps: 10 });
      await page.mouse.up();
      await expect.poll(reorders).toBe(1);
    });
  }
});

test.describe("backend-owned transport toggle with delayed acknowledgement (physical Space)", () => {
  test("two presses before the first ACK are queued in order and reach the backend as two distinct ids", async ({ page }) => {
    await installTauriFixture(page, { tracks: [track("a", "A")] });
    await page.addInitScript(() => {
      const w = window as unknown as { __ids: string[]; __release: Array<() => void>; __TAURI_INTERNALS__: { invoke: (c: string, a: { requestId?: string }) => Promise<unknown> } };
      w.__ids = []; w.__release = [];
      const original = w.__TAURI_INTERNALS__.invoke;
      let playing = false;
      w.__TAURI_INTERNALS__.invoke = (cmd, args) => {
        if (cmd === "transport_register") return Promise.resolve("t1");
        if (cmd === "transport_release") return Promise.resolve(null);
        if (cmd !== "transport_toggle") return original(cmd, args);
        w.__ids.push(args.requestId ?? "?");
        playing = !playing; // backend model: decide + flip in one step
        const state = { playing, position_sample: 0, loop_enabled: false, loop_start: 0, loop_end: 0 };
        return new Promise(resolve => w.__release.push(() => resolve(state)));
      };
    });
    await page.goto("/");
    await expect(page.locator(".app-shell")).toBeVisible();
    await page.locator(".app-shell").click({ position: { x: 3, y: 3 } });
    await page.keyboard.press("Space"); await page.keyboard.press("Space");
    const ids = () => page.evaluate(() => (window as unknown as { __ids: string[] }).__ids.slice());
    await expect.poll(async () => (await ids()).length).toBe(1);        // the second press waits for the first ACK
    await page.evaluate(() => (window as unknown as { __release: Array<() => void> }).__release[0]());
    await expect.poll(async () => (await ids()).length).toBe(2);
    const [first, second] = await ids();
    expect(first).not.toBe(second);
    expect(Number(first.split(":").pop())).toBeLessThan(Number(second.split(":").pop()));
  });
});
