import { expect, test } from "@playwright/test";
import { installTauriFixture } from "./tauriFixture";
import type { TrackDetail } from "../src/types";

test.use({ viewport: { width: 1280, height: 900 }, launchOptions: { args: ["--use-angle=swiftshader", "--enable-unsafe-swiftshader"] } });

function makeTrack(index: number): TrackDetail {
  const trackId = `Track ${String(index + 1).padStart(2, "0")}`;
  return {
    track_id: trackId,
    kind: "midi",
    name: trackId,
    gain_db: 0,
    pan: 0,
    mute: false,
    solo: false,
    effects: [],
    plugin_health: [],
    automation: [],
    clips: [{
      clip_id: `clip-${index}`,
      placement: { type: "musical", start: 0 },
      extent: { type: "musical", len: 4 * 3_840_000 },
      content: { type: "midi", value: { local_start: 0, local_len: 4 * 3_840_000, notes: [] } },
      fades: { fade_in: null, fade_out: null },
      gain_db: 0,
    }],
  };
}

test("timeline controls and ruler stay aligned and reachable while scrolling lower tracks", async ({ page }) => {
  await installTauriFixture(page, {
    tracks: Array.from({ length: 12 }, (_, index) => makeTrack(index)),
    markers: [
      { id: "start", name: "Start", position: { type: "musical", start: 0 } },
      { id: "later", name: "Later", position: { type: "musical", start: 4 * 3_840_000 } },
    ],
  });
  await page.goto("/");
  await page.evaluate(() => {
    const internals = window.__TAURI_INTERNALS__!;
    const invoke = internals.invoke;
    internals.invoke = async (command, args) => {
      if (command === "transport_control") {
        const action = args?.action as { sample?: number } | undefined;
        document.body.dataset.timelineSeekSample = String(action?.sample ?? -1);
      }
      return invoke(command, args);
    };
  });

  const viewport = page.locator(".timeline-viewport");
  const toolbar = page.locator(".timeline-toolbar");
  const leftRuler = page.locator(".track-header-ruler");
  await expect(toolbar).toBeVisible();
  await expect(leftRuler).toBeVisible();
  await expect.poll(() => viewport.evaluate((node) => node.scrollHeight > node.clientHeight)).toBe(true);

  const viewportBox = await viewport.boundingBox();
  const toolbarHeight = (await toolbar.boundingBox())!.height;
  const lowerHeader = page.locator(".track-header").last();
  const lowerClip = page.locator('[data-clip-id="clip-11"]');
  const rowOffsetBefore = (await lowerClip.boundingBox())!.y - (await lowerHeader.boundingBox())!.y;
  // The semantic region overlay is inset 2px from its track's canvas row.
  expect(rowOffsetBefore).toBeCloseTo(2, 0);
  await viewport.evaluate((node) => { node.scrollTop = node.scrollHeight; });
  await expect.poll(async () => {
    const box = await toolbar.boundingBox();
    return box ? Math.abs(box.y - viewportBox!.y) < 2 : false;
  }).toBe(true);
  const leftRulerBox = await leftRuler.boundingBox();
  expect(Math.abs(leftRulerBox!.y - viewportBox!.y)).toBeLessThan(2);
  const stickyRuler = page.locator(".timeline-sticky-ruler");
  const rulerBox = await stickyRuler.boundingBox();
  expect(Math.abs(rulerBox!.y - (viewportBox!.y + toolbarHeight))).toBeLessThan(2);
  expect(rulerBox!.height).toBe(48);

  const markerLaneBox = await page.locator(".timeline-marker-lane").boundingBox();
  expect(markerLaneBox!.y).toBeCloseTo(rulerBox!.y, 0);
  const startMarkerBox = await page.locator(".timeline-marker").filter({ hasText: "Start" }).boundingBox();
  expect(startMarkerBox!.y).toBeGreaterThanOrEqual(rulerBox!.y + 24);
  expect(startMarkerBox!.y + startMarkerBox!.height).toBeLessThanOrEqual(rulerBox!.y + rulerBox!.height);
  expect(leftRulerBox!.height).toBeCloseTo(toolbarHeight + rulerBox!.height, 0);
  await expect(page.locator(".timeline-marker").filter({ hasText: "Start" })).toBeInViewport();
  await page.mouse.click(rulerBox!.x + 160, rulerBox!.y + 12);
  await expect.poll(() => page.locator("body").getAttribute("data-timeline-seek-sample")).not.toBeNull();
  expect(Number(await page.locator("body").getAttribute("data-timeline-seek-sample"))).toBeGreaterThan(0);
  const scaleSeekSample = Number(await page.locator("body").getAttribute("data-timeline-seek-sample"));
  await page.locator("body").evaluate(node => { delete node.dataset.timelineSeekSample; });
  await page.mouse.click(rulerBox!.x + 160, rulerBox!.y + 36);
  await expect.poll(async () => Number(await page.locator("body").getAttribute("data-timeline-seek-sample"))).toBe(scaleSeekSample);

  await page.locator(".timeline-marker").filter({ hasText: "Start" }).click({ button: "right" });
  const markerMenu = page.locator(".timeline-context-menu");
  await expect(markerMenu).toBeInViewport();
  const markerMenuBox = (await markerMenu.boundingBox())!;
  expect(markerMenuBox.y).toBeGreaterThanOrEqual(startMarkerBox!.y);
  expect(markerMenuBox.y).toBeLessThanOrEqual(startMarkerBox!.y + startMarkerBox!.height);
  await page.mouse.click(rulerBox!.x + 160, rulerBox!.y + 12);

  const lowerHeaderBox = await lowerHeader.boundingBox();
  const lowerClipBox = await lowerClip.boundingBox();
  expect(lowerHeaderBox).not.toBeNull();
  expect(lowerClipBox).not.toBeNull();
  expect(lowerClipBox!.y - lowerHeaderBox!.y).toBeCloseTo(rowOffsetBefore, 0);
  await expect(lowerClip).toBeInViewport();

  const toolbarActions = ["Fit", "Follow"];
  await expect(toolbar.getByRole("button")).toHaveCount(2);
  for (const name of toolbarActions) {
    await expect(toolbar.getByRole("button", { name, exact: true })).toBeInViewport();
  }
  await expect(toolbar.getByRole("combobox", { name: "Snap", exact: true })).toBeInViewport();

  const fitBox = (await toolbar.getByRole("button", { name: "Fit", exact: true }).boundingBox())!;
  const toolbarBox = (await toolbar.boundingBox())!;
  const toggleBox = (await page.locator(".track-lane-toggles").boundingBox())!;
  const rulerHeaderBox = (await page.locator(".track-header-ruler").boundingBox())!;
  expect(fitBox.x).toBeGreaterThan(toolbarBox.x + toolbarBox.width / 2);
  expect(toggleBox.y + toggleBox.height / 2).toBeCloseTo(fitBox.y + fitBox.height / 2, 0);
  expect(rulerHeaderBox.x + rulerHeaderBox.width - toggleBox.x - toggleBox.width).toBeLessThan(12);

  await page.mouse.click(lowerClipBox!.x + 24, lowerClipBox!.y + 24);
  await expect(page.getByRole("tab", { name: "Clip", exact: true })).toHaveCount(0);
  await page.screenshot({ path: "../../tmp/gui-audit-20261002/timeline-sticky-ruler-v37.png" });
});
