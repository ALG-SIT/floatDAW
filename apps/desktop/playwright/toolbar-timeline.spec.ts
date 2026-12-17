import { expect, test } from "@playwright/test";
import { installTauriFixture } from "./tauriFixture";
import type { DesktopState, TrackDetail } from "../src/types";
import process from "node:process";
import { readFileSync } from "node:fs";

const track: TrackDetail = {
  track_id: "midi", name: "MIDI", kind: "midi", gain_db: 0, pan: 0, mute: false, solo: false,
  effects: [], plugin_health: [], automation: [], clips: [{
    clip_id: "region", placement: { type: "musical", start: 0 }, extent: { type: "musical", len: 7_680_000 },
    content: { type: "midi", value: { local_start: 0, local_len: 7_680_000, notes: [] } },
    fades: { fade_in: null, fade_out: null }, gain_db: 0,
  }],
};
const project: Partial<DesktopState> = {
  tracks: [track], meter_segments: [{ id: "origin", start_beat: 0, time_signature: { numerator: 4, denominator: 4 } },
    { id: "meter-change", start_beat: 2_880_000, time_signature: { numerator: 3, denominator: 8 } }],
};
test.use({ viewport: { width: 1440, height: 900 }, launchOptions: { args: ["--use-angle=swiftshader", "--enable-unsafe-swiftshader"] } });

test("transport cluster is centered and readouts share size and alignment", async ({ page }) => {
  await installTauriFixture(page, project);
  await page.goto("/");
  await expect(page.locator(".transport-display")).toBeVisible();
  const metrics = await page.evaluate(() => {
    const center = (el: Element) => { const r = el.getBoundingClientRect(); return r.left + r.width / 2; };
    const toolbar = document.querySelector(".workspace-toolbar")!;
    const controls = [...document.querySelectorAll(".transport-start, .transport-display, .transport-metronome")];
    const left = Math.min(...controls.map(el => el.getBoundingClientRect().left));
    const right = Math.max(...controls.map(el => el.getBoundingClientRect().right));
    return { delta: (left + right) / 2 - center(toolbar), values: [...document.querySelectorAll(".transport-readout > :is(strong, input, .transport-meter-trigger)")].map(el => ({ delta: center(el) - center(el.parentElement!), size: getComputedStyle(el).fontSize })) };
  });
  expect(Math.abs(metrics.delta)).toBeLessThan(1);
  expect(metrics.values).toHaveLength(4);
  expect(new Set(metrics.values.map(v => v.size)).size).toBe(1);
  for (const value of metrics.values) expect(Math.abs(value.delta)).toBeLessThan(1);
});

test("meter menu is anchored to the number and custom validation gates the batch", async ({ page }) => {
  await installTauriFixture(page, { ...project, revision: 17 });
  await page.goto("/");
  const trigger = page.getByRole("button", { name: "Meter: 4/4" });
  await expect(trigger).toHaveText("4/4");
  const commands = await page.evaluateHandle(() => {
    const batches: unknown[] = [];
    const ipc = (window as Window & { __TAURI_INTERNALS__?: {
      invoke: (command: string, args?: unknown, options?: unknown) => Promise<unknown>;
    } }).__TAURI_INTERNALS__;
    if (!ipc) throw new Error("Missing Tauri fixture");
    const invoke = ipc.invoke.bind(ipc);
    ipc.invoke = (command, args, options) => {
      if (command === "apply_batch") batches.push(args);
      return invoke(command, args, options);
    };
    return batches;
  });
  await trigger.click();
  const menu = page.getByRole("menu", { name: "Meter" });
  await expect(menu.getByRole("menuitemradio", { checked: true })).toHaveText("4/4");
  const anchor = (await trigger.boundingBox())!;
  const popup = (await menu.boundingBox())!;
  expect(Math.abs((anchor.x + anchor.width / 2) - (popup.x + popup.width / 2))).toBeLessThanOrEqual(1);
  expect(popup.y - (anchor.y + anchor.height)).toBe(6);
  await menu.getByText("Custom…").click();
  const dialog = page.getByRole("dialog", { name: "Meter" });
  await dialog.getByLabel("Beats per bar").fill("7");
  await dialog.getByLabel("Note value").selectOption("8");
  await dialog.getByLabel("Beat groups").fill("2+3");
  await page.mouse.click(4, 4);
  await expect(dialog.getByRole("alert")).toBeVisible();
  expect(await commands.jsonValue()).toEqual([]);
  await dialog.getByLabel("Beat groups").fill("2+2+3");
  await page.mouse.click(4, 4);
  await expect(dialog).toBeHidden();
  expect(await commands.jsonValue()).toMatchObject([{
    source: "ui", baseRevision: 17,
    batch: { commands: [{ kind: "set_meter_change_value", payload: { id: "origin", numerator: 7, denominator: 8, beat_groups: [2, 2, 3] } }] },
  }]);
});

test("timeline region has a 2px inset and 76px body", async ({ page }) => {
  await installTauriFixture(page, project);
  await page.goto("/");
  const region = page.locator('[data-clip-id="region"]');
  await expect(region).toHaveCSS("top", "50px");
  await expect(region).toHaveCSS("height", "76px");
});

test("WebGL paints the meter-change bar and fainter beat only in empty space", async ({ page }) => {
  await page.emulateMedia({ colorScheme: "dark" });
  await installTauriFixture(page, project);
  await page.goto("/");
  await expect(page.locator('[data-clip-id="region"]')).toBeVisible();
  const canvas = (await page.locator("#timeline-region-canvas").boundingBox())!;
  const region = (await page.locator('[data-clip-id="region"]').boundingBox())!;
  // At constant tempo the region spans eight quarter notes. The meter changes
  // after three, then its first eighth-note subdivision is half a quarter later.
  const barX = Math.round(region.width * 3 / 8);
  const beatX = Math.round(region.width * 3.5 / 8);
  const shot = await page.screenshot({ clip: { x: Math.round(canvas.x), y: Math.round(canvas.y), width: beatX + 4, height: 160 }, scale: "css" });
  const pixels = await page.evaluate(async ({ data, barX, beatX }) => {
    const img = new Image(); img.src = `data:image/png;base64,${data}`; await img.decode();
    const canvas = document.createElement("canvas");
    canvas.width = img.width; canvas.height = img.height;
    const ctx = canvas.getContext("2d")!;
    ctx.drawImage(img, 0, 0);
    const red = (x: number, y: number) => ctx.getImageData(x, y, 1, 1).data[0];
    return {
      bar: red(barX, 145) - red(barX - 1, 145),
      beat: red(beatX, 145) - red(beatX - 1, 145),
      coveredBar: red(barX, 85) - red(barX - 1, 85),
      coveredBeat: red(beatX, 85) - red(beatX - 1, 85),
      bodyBottom: red(barX - 1, 125) - red(barX - 1, 126),
    };
  }, { data: shot.toString("base64"), barX, beatX });
  expect(pixels.bar).toBeGreaterThan(20);
  expect(pixels.beat).toBeGreaterThan(4);
  expect(pixels.beat).toBeLessThan(pixels.bar);
  expect(pixels.coveredBar).toBe(0);
  expect(pixels.coveredBeat).toBe(0);
  expect(Math.abs(pixels.bodyBottom)).toBeGreaterThan(10);
});

for (const theme of ["light", "dark"] as const) {
  test(`capture Jazz arrangement in ${theme}`, async ({ page }) => {
    const statePath = process.env.FLOAT_S1_JAZZ_STATE;
    test.skip(!statePath, "Jazz fixture is local evidence only");
    await page.emulateMedia({ colorScheme: theme });
    await installTauriFixture(page, JSON.parse(readFileSync(statePath!, "utf8")));
    await page.goto("/");
    await expect(page.locator(".timeline-region").first()).toBeVisible();
    await expect(page.locator("html")).toHaveAttribute("data-theme", theme);
    await page.screenshot({ path: `${process.env.FLOAT_UI_EVIDENCE_DIR}/arrangement-${theme}.png` });
  });
}
