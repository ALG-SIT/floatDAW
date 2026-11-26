import { expect, test, type Page } from "@playwright/test";
import { installTauriFixture } from "./tauriFixture";
import type {} from "../src/remoteBackend";
import type { TrackDetail } from "../src/types";
declare global { interface Window { __importRequests?: { command: string; args: Record<string, unknown> }[] } }

const item = { id: "loop:drag", name: "Drag me 120bpm", path: "/audio/loops/drag-me.wav", folder: "/audio/loops", tags: ["drag"] };

async function ensureBrowserVisible(page: Page) {
  const browser = page.locator(".browser-pane");
  if (!(await browser.isVisible())) await page.getByRole("button", { name: "Browser", exact: true }).click();
  await expect(browser).toBeVisible();
}

async function openLoops(page: Page, tracks: TrackDetail[] = [], bpm?: number) {
  await installTauriFixture(page, { tracks });
  await page.addInitScript(({ loop, bpm }) => {
    const internals = window.__TAURI_INTERNALS__!;
    const original = internals.invoke;
    window.__importRequests = [];
    internals.invoke = async (command, args = {}) => {
      if (command === "list_loop_library") return [loop];
      if (command === "search_loop_library" && bpm) return { results: [{ ...loop, analysis: { musical: { analyzer_version: 1, source: "estimated", sample_kind: { value: "loop", basis: "fixture", confidence: "tentative" }, tempo_candidates: [{ bpm, source: "filename", relation: "primary", periodicity: 1 }], key_candidates: [], key_basis: "fixture", analyzed_seconds: 2, truncated: false } } }] };
      if (command === "get_loop_library_index_status") return { indexing: false, total: 1, embedded: 1, last_error: null, retry_pending: false };
      if (command === "get_loop_waveform") return { peaks: Array.from({ length: 96 }, (_, i) => (i % 8) / 8), rms: Array.from({ length: 96 }, (_, i) => (i % 8) / 16), duration_seconds: 2 };
      if (command === "inspect_import_files") {
        window.__importRequests!.push({ command, args });
        return [{ kind: "audio", path: loop.path, file_name: loop.name, tempo: null, midi_parts: [], error: null }];
      }
      if (command === "import_media_new_track" || command === "import_media_to_track") {
        window.__importRequests!.push({ command, args });
        return args.jobId;
      }
      return original(command, args);
    };
  }, { loop: item, bpm });
  await page.goto("/");
  if (tracks.length === 0) await page.getByRole("button", { name: /^Empty project/ }).click();
  await expect(page.locator(".timeline-container")).toBeVisible();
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

test("loop results have compact rows with a right-aligned waveform and no add action", async ({ page }) => {
  await openLoops(page);
  const row = page.locator(".loop-entry").first();
  const waveform = row.locator(".loop-waveform");
  const name = row.locator(".loop-entry-name");
  await expect(waveform.locator("svg")).toBeVisible();
  const [rowBox, waveBox, nameBox] = await Promise.all([row.boundingBox(), waveform.boundingBox(), name.boundingBox()]);
  expect(rowBox!.height).toBeGreaterThanOrEqual(46);
  expect(rowBox!.height).toBeLessThanOrEqual(54);
  expect(waveBox!.width).toBeCloseTo(64);
  expect(waveBox!.x).toBeGreaterThanOrEqual(nameBox!.x + nameBox!.width);
  await expect(row.locator(".is-length")).toHaveText("2 s");
  await expect(row).not.toContainText("?");
  await expect(row.getByRole("button", { name: /add|insert/i })).toHaveCount(0);
});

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

  // Escape cancels even when the pointer is over a valid landing position.
  const timeline = await page.locator(".timeline-container").boundingBox();
  const x = timeline!.x + timeline!.width / 2;
  const y = timeline!.y + Math.min(120, timeline!.height / 2);
  release = await dragRowTo(page, x, y);
  await expect(page.locator(".loop-drop-new-lane")).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(page.locator(".loop-drop-overlay")).toHaveCount(0);
  await release();
  expect(await page.evaluate(() => window.__importRequests)).toEqual([]);

  // Released over the timeline: imported at the drop position.
  release = await dragRowTo(page, x, y);
  const preview = page.locator(".loop-drop-region");
  await expect(preview).toBeVisible();
  await expect(preview).toContainText(item.name);
  await expect(preview.locator("svg")).toBeVisible();
  const previewBox = await preview.boundingBox();
  const anchor = Number(await preview.getAttribute("data-anchor-sample"));
  // At the starting zoom (100 CSS px/s) a two-second loop is 200px wide.
  expect(previewBox!.width).toBeCloseTo(200, 0);
  expect(previewBox!.x - timeline!.x).toBeCloseTo(anchor / 480, 0);
  const screenshot = testInfo.outputPath("loop-drag-over-timeline.png");
  await page.screenshot({ path: screenshot });
  await testInfo.attach("loop-drag-over-timeline", { path: screenshot, contentType: "image/png" });
  await release();
  await expect(page.locator(".loop-drop-overlay")).toHaveCount(0);
  await expect.poll(() => page.evaluate(() => window.__importRequests?.length)).toBe(2);
  const [inspect, imported] = await page.evaluate(() => window.__importRequests!);
  expect(inspect.args).toEqual({ paths: [item.path], anchorSample: anchor });
  expect(anchor).toBeGreaterThan(0);
  expect(imported.command).toBe("import_media_new_track");
  expect(imported.args).toMatchObject({ path: item.path, startSample: anchor });
  // The release click did not start a preview.
  await expect(page.locator(".loop-entry.is-playing")).toHaveCount(0);
});

test("a snapped loop highlights only the intersection and imports to the existing audio track", async ({ page }) => {
  await openLoops(page, [{
    track_id: "audio-target", kind: "audio", name: "Existing audio", gain_db: 0, pan: 0, mute: false, solo: false,
    effects: [], plugin_health: [], automation: [], clips: [{
      clip_id: "existing-clip", placement: { type: "absolute", start: 12_000 },
      extent: { type: "samples", len: 48_000 }, content: { type: "audio", value: { media_id: "existing-media", source_start: 0, source_len: 48_000, stretch: { type: "none" } } },
      fades: { fade_in: null, fade_out: null }, gain_db: 0,
    }],
  }]);
  await page.getByRole("combobox", { name: "Snap" }).selectOption("1/4");
  const existing = (await page.locator('[data-clip-id="existing-clip"]').boundingBox())!;
  const track = await page.locator(".track-header").first().boundingBox();
  const release = await dragRowTo(page, existing.x + existing.width * .35, track!.y + track!.height / 2);
  const preview = page.locator(".loop-drop-region");
  await expect(preview).toHaveAttribute("data-anchor-sample", "24000");
  const intersection = preview.locator(".loop-drop-overlap");
  await expect(intersection).toBeVisible();
  expect((await intersection.boundingBox())!.width).toBeCloseTo(existing.width * .75, 0);
  await expect(page.locator(".loop-drop-new-lane")).toHaveCount(0);
  await release();
  await expect.poll(() => page.evaluate(() => window.__importRequests?.length)).toBe(2);
  const [, request] = await page.evaluate(() => window.__importRequests!);
  expect(request.command).toBe("import_media_to_track");
  expect(request.args).toMatchObject({ trackId: "audio-target", startSample: 24_000, path: item.path });
});


test("tempo-matched loop preview and drop use the same duration factor", async ({ page }) => {
  await openLoops(page, [], 90);
  const timeline = (await page.locator(".timeline-container").boundingBox())!;
  const x = timeline.x + timeline.width / 2;
  const y = timeline.y + Math.min(120, timeline.height / 2);
  const release = await dragRowTo(page, x, y);
  const preview = page.locator(".loop-drop-region");
  await expect(preview.locator("svg")).toBeVisible();
  expect((await preview.boundingBox())!.width).toBeCloseTo(150, 0);
  expect((await page.locator(".loop-drop-original").boundingBox())!.width).toBeCloseTo(200, 0);
  const anchor = Number(await preview.getAttribute("data-anchor-sample"));
  await release();
  await expect.poll(() => page.evaluate(() => window.__importRequests?.length)).toBe(2);
  const [, request] = await page.evaluate(() => window.__importRequests!);
  expect(request.args).toMatchObject({ startSample: anchor, stretchFactor: 0.75 });
});


test("disabling tempo match preserves source length and the preference", async ({ page }) => {
  await openLoops(page, [], 90);
  await expect(page.locator(".loop-tempo-badge")).toHaveText("→120");
  const match = page.getByRole("switch", { name: "Match tempo" });
  await match.uncheck();
  const timeline = (await page.locator(".timeline-container").boundingBox())!;
  const release = await dragRowTo(page, timeline.x + timeline.width / 2, timeline.y + Math.min(120, timeline.height / 2));
  const preview = page.locator(".loop-drop-region");
  await expect(preview.locator("svg")).toBeVisible();
  expect((await preview.boundingBox())!.width).toBeCloseTo(200, 0);
  await expect(page.locator(".loop-drop-original")).toHaveCount(0);
  await release();
  await expect.poll(() => page.evaluate(() => window.__importRequests?.length)).toBe(2);
  const [, request] = await page.evaluate(() => window.__importRequests!);
  expect(request.args).not.toHaveProperty("stretchFactor");
  await page.reload();
  await page.getByRole("button", { name: /^Empty project/ }).click();
  await ensureBrowserVisible(page);
  await page.getByRole("tab", { name: "Loops", exact: true }).click();
  await expect(match).toBeVisible();
  await expect(match).not.toBeChecked();
});
