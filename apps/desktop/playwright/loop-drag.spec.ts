import { expect, test, type Page } from "@playwright/test";
import { installTauriFixture } from "./tauriFixture";
import type {} from "../src/remoteBackend";
declare global { interface Window { __importRequests?: unknown[] } }

const item = { id: "loop:drag", name: "Drag me 120bpm", path: "/audio/loops/drag-me.wav", folder: "/audio/loops", tags: ["drag"] };

async function ensureBrowserVisible(page: Page) {
  const browser = page.locator(".browser-pane");
  if (!(await browser.isVisible())) await page.getByRole("button", { name: "Browser", exact: true }).click();
  await expect(browser).toBeVisible();
}

async function openLoops(page: Page) {
  await installTauriFixture(page);
  await page.addInitScript((loop) => {
    const internals = window.__TAURI_INTERNALS__!;
    const original = internals.invoke;
    window.__importRequests = [];
    internals.invoke = async (command, args) => {
      if (command === "list_loop_library") return [loop];
      if (command === "get_loop_library_index_status") return { indexing: false, total: 1, embedded: 1, last_error: null, retry_pending: false };
      if (command === "get_loop_waveform") return { peaks: Array.from({ length: 96 }, (_, i) => (i % 8) / 8), rms: Array.from({ length: 96 }, (_, i) => (i % 8) / 16), duration_seconds: 2 };
      if (command === "inspect_import_files") { window.__importRequests!.push(args); return []; }
      return original(command, args);
    };
  }, item);
  await page.goto("/");
  await page.getByRole("button", { name: /^Empty project/ }).click();
  await ensureBrowserVisible(page);
  await page.getByRole("tab", { name: "Loops", exact: true }).click();
}

async function dragRowTo(page: Page, x: number, y: number) {
  const source = await page.locator(".loop-entry .loop-waveform").first().boundingBox();
  await page.mouse.move(source!.x + 20, source!.y + 10);
  await page.mouse.down();
  await page.mouse.move(source!.x + 40, source!.y + 20, { steps: 3 });
  await page.mouse.move(x, y, { steps: 8 });
  return () => page.mouse.up();
}

test("a loop row dragged onto the timeline is imported there; released elsewhere it is not", async ({ page }, testInfo) => {
  await openLoops(page);
  // Peaks arrive through get_loop_waveform and render as bars.
  await expect(page.locator(".loop-entry .loop-waveform.is-ready svg")).toHaveCount(1);

  // Released back over the browser list: cancelled.
  const list = await page.locator(".loop-library").boundingBox();
  let release = await dragRowTo(page, list!.x + list!.width / 2, list!.y + list!.height - 20);
  await expect(page.locator(".loop-drag-ghost")).toHaveText(/Drag me 120bpm/);
  await release();
  await expect(page.locator(".loop-drag-ghost")).toHaveCount(0);
  expect(await page.evaluate(() => window.__importRequests)).toEqual([]);

  // Released over the timeline: imported at the drop position.
  const timeline = await page.locator(".timeline-container").boundingBox();
  release = await dragRowTo(page, timeline!.x + timeline!.width / 2, timeline!.y + Math.min(120, timeline!.height / 2));
  const screenshot = testInfo.outputPath("loop-drag-over-timeline.png");
  await page.screenshot({ path: screenshot });
  await testInfo.attach("loop-drag-over-timeline", { path: screenshot, contentType: "image/png" });
  await release();
  await expect.poll(() => page.evaluate(() => window.__importRequests?.length)).toBe(1);
  const [request] = await page.evaluate(() => window.__importRequests!) as { paths: string[]; anchorSample: number }[];
  expect(request.paths).toEqual([item.path]);
  expect(request.anchorSample).toBeGreaterThan(0);
  // The release click did not start a preview.
  await expect(page.locator(".loop-entry.is-playing")).toHaveCount(0);
});
