import { expect, test, type Page } from "@playwright/test";
import { installTauriFixture } from "./tauriFixture";
import type { TrackDetail } from "../src/types";

// Real React/CSS in Chromium; only the Tauri IPC boundary is mocked.
test.use({ deviceScaleFactor: 2, launchOptions: { args: ["--use-angle=swiftshader", "--enable-unsafe-swiftshader"] } });

const midi: TrackDetail = {
  track_id: "piano", kind: "midi", name: "Piano", gain_db: 0, pan: 0, mute: false, solo: false,
  effects: [], plugin_health: [], automation: [], clips: [{
    clip_id: "notes", placement: { type: "musical", start: 0 }, extent: { type: "musical", len: 15_360_000 },
    content: { type: "midi", value: { notes: [{ channel: 0, key: 60, start: 0, len: 960_000, velocity: 90 }], events: [], local_start: 0, local_len: 15_360_000 } },
    fades: { fade_in: null, fade_out: null }, gain_db: 0,
  }],
};

const dockHeight = async (page: Page) => (await page.locator(".bottom-dock").boundingBox())!.height;

for (const theme of ["light", "dark"]) {
  test(`dock keeps one height across tabs, the toolbar has no rule and a hidden dock leaves nothing (${theme})`, async ({ page }) => {
    await page.setViewportSize({ width: 1440, height: 900 });
    await installTauriFixture(page, { tracks: [midi] });
    await page.goto("/");
    await page.evaluate(t => { document.documentElement.dataset.theme = t; }, theme);
    await expect(page.locator(".bottom-dock")).toBeVisible();

    // 1. No rule under the transport row.
    const border = await page.locator(".workspace-toolbar").evaluate(e => getComputedStyle(e).borderBottomWidth);
    expect(border).toBe("0px");

    // 2. Mixer -> piano roll -> mixer keeps the same height.
    const mixer = await dockHeight(page);
    const clip = (await page.locator('[data-clip-id="notes"]').boundingBox())!;
    await page.mouse.click(clip.x + 30, clip.y + 12);
    const dock = page.locator(".bottom-dock");
    await dock.getByRole("tab", { name: "Piano Roll", exact: true }).click();
    await expect(page.locator(".piano-roll-workspace")).toBeVisible();
    expect(await dockHeight(page)).toBe(mixer);
    await dock.getByRole("tab", { name: "Mixer", exact: true }).click();
    expect(await dockHeight(page)).toBe(mixer);
    await dock.getByRole("tab", { name: "Piano Roll", exact: true }).click();
    expect(await dockHeight(page)).toBe(mixer);

    // 3. Hiding the editor removes the dock entirely; the timeline reaches the status bar.
    const timelineBefore = (await page.locator(".timeline-viewport").boundingBox())!;
    await page.getByRole("button", { name: "Hide editor", exact: true }).click();
    await expect(page.locator(".bottom-dock")).toBeHidden();
    const timelineAfter = (await page.locator(".timeline-viewport").boundingBox())!;
    expect(timelineAfter.height).toBeGreaterThan(timelineBefore.height);
    await page.getByRole("button", { name: "Show editor", exact: true }).click();
    expect(await dockHeight(page)).toBe(mixer);
  });
}

test("the clip fill stays inside the rounded region border", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await installTauriFixture(page, { tracks: [midi] });
  await page.goto("/");
  await page.evaluate(() => { document.documentElement.dataset.theme = "light"; });
  const region = page.locator('[data-clip-id="notes"]');
  await expect(region).toBeVisible();
  await page.waitForTimeout(400);
  const box = (await region.boundingBox())!;
  const shot = await page.screenshot({ clip: { x: box.x, y: box.y - 2, width: 40, height: 40 } });
  // Decode the PNG in the page to sample pixels without extra dependencies.
  const samples = await page.evaluate(async (data) => {
    const img = new Image();
    img.src = `data:image/png;base64,${data}`;
    await img.decode();
    const canvas = document.createElement("canvas");
    canvas.width = img.width; canvas.height = img.height;
    const ctx = canvas.getContext("2d")!;
    ctx.drawImage(img, 0, 0);
    const px = (x: number, y: number) => Array.from(ctx.getImageData(x, y, 1, 1).data.slice(0, 3));
    // 2x device scale, clip origin 2 CSS px above the region: the 2px lane gap above the region is
    // the lane reference, and region-relative CSS (1,1) lies outside the 6px arc.
    return { outsideCorner: px(2, 6), lane: px(40, 1), inside: px(40, 40) };
  }, shot.toString("base64"));
  const distance = (a: number[], b: number[]) => Math.hypot(a[0] - b[0], a[1] - b[1], a[2] - b[2]);
  // Just inside the box but outside the arc the lane colour shows, not the clip fill.
  expect(distance(samples.outsideCorner, samples.lane)).toBeLessThan(12);
  expect(distance(samples.inside, samples.lane)).toBeGreaterThan(12);
});
