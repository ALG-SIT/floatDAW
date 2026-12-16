import { expect, test } from "@playwright/test";
import { installTauriFixture } from "./tauriFixture";
import { openContextPanel } from "./workspaceHelpers";

test.use({ launchOptions: { args: ["--use-angle=swiftshader", "--enable-unsafe-swiftshader"] } });

test("mix analysis is visual and survives leaving and returning to the tab", async ({ page }, testInfo) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await installTauriFixture(page, { transport: { playing: false, position_sample: 0,
    musical: { bar: 1, beat: 1, tick: 0 }, loop_enabled: true, loop_start: 48_000, loop_end: 96_000,
    metronome_enabled: false, metronome_volume: 0.7 } });
  await page.addInitScript(() => {
    const original = window.__TAURI_INTERNALS__!.invoke;
    let analyses = 0;
    (window as unknown as { __ANALYSES__: () => number }).__ANALYSES__ = () => analyses;
    window.__TAURI_INTERNALS__!.invoke = async (command, args = {}) => {
      if (command === "analyze_project") {
        analyses++;
        const state = await original("query_state", {}) as { revision: number };
        const range = (Reflect.get(args, "range") as { start_sample: number; end_sample: number } | null) ?? { start_sample: 0, end_sample: 480_000 };
        const frames = range.end_sample - range.start_sample;
        return {
          revision: state.revision,
          range,
          project_end_sample: 480_000,
          truncated: false,
          fidelity: { status: "full" },
          analysis: {
            sample_rate: 48_000,
            channels: 2,
            frames,
            loudness: { integrated_lufs: -9.2, max_short_term_lufs: frames < 144_000 ? null : -7.5, true_peak_dbtp: 0.4 },
            spectrum: { bands: { low_db: -12, low_mid_db: -18, mid_db: -22, high_mid_db: -28, high_db: -36 }, centroid_hz: 1800, crest_factor_db: 9.5 },
            diagnostics: { silence: [], clipping: [{ start_frame: 96_000, end_frame: 96_010 }] },
          },
          stereo: { correlation: 0.62, width_db: -8.1 },
        };
      }
      return original(command, args);
    };
  });
  await page.goto("/");
  await page.getByRole("button", { name: /^Empty project/ }).click();
  await openContextPanel(page);
  const tabs = page.locator(".context-tabs");
  await tabs.getByRole("tab", { name: "Analysis", exact: true }).click();
  const panel = page.locator("#context-panel-analysis");
  await panel.locator(".analysis-run").click();
  await expect(panel.locator("[role=meter]:visible").first()).toBeVisible();
  const controls = panel.locator(".analysis-controls");
  await expect(controls.locator(".analysis-range-heading")).toHaveText("Analysis range");
  await expect(controls.locator(".analysis-scope")).toHaveCSS("background-color", "rgba(0, 0, 0, 0)");
  await expect(controls.locator(".analysis-scope button.active")).toHaveCSS("background-color", "rgba(0, 0, 0, 0)");
  const range = await controls.locator(".analysis-scope").boundingBox();
  const run = await controls.locator(".analysis-run").boundingBox();
  expect(range?.y).toBe(run?.y);
  const tabsBox = (await tabs.boundingBox())!;
  expect(range!.y - tabsBox.y - tabsBox.height).toBe(12);
  expect(range && run && run.x - range.x - range.width).toBeGreaterThanOrEqual(8);
  const meters = await panel.locator("[role=meter]:visible").count();
  expect(meters).toBeGreaterThan(3);
  const bars = panel.locator(".analysis-band-plot");
  await expect(bars).toHaveCount(5);
  const bandPaint = await bars.evaluateAll(plots => plots.map(plot => {
    const [guide, bar] = [...plot.querySelectorAll("i")];
    return { height: bar.getBoundingClientRect().height, matchesGuide: getComputedStyle(bar).backgroundColor === getComputedStyle(guide).backgroundColor };
  }));
  expect(bandPaint.every(bar => bar.height > 12 && !bar.matchesGuide)).toBe(true);
  const loop = panel.getByRole("button", { name: "Loop range", exact: true });
  await loop.click();
  await expect(loop).toHaveAttribute("aria-pressed", "true");
  await expect(panel.locator(".analysis-results")).toHaveCount(0);
  await panel.getByRole("button", { name: "Analyze this range" }).click();
  await expect(panel.locator(".analysis-result-meta")).toContainText("0:01–0:02");
  await expect(panel.locator(".analysis-hero")).toContainText("— (range is under 3 seconds)");
  await panel.getByRole("button", { name: "Whole song", exact: true }).click();
  await expect(panel.locator(".analysis-result-meta")).toContainText("0:00–0:10");
  await loop.click();
  await expect(panel.locator(".analysis-result-meta")).toContainText("0:01–0:02");
  for (const theme of ["light", "dark"] as const) {
    await page.emulateMedia({ colorScheme: theme });
    await expect(page.locator("html")).toHaveAttribute("data-theme", theme);
    await page.screenshot({ path: testInfo.outputPath(`analysis-${theme}.png`) });
  }
  const box = await panel.boundingBox();
  const scrollWidth = await panel.evaluate((node) => node.scrollWidth - node.clientWidth);
  expect(box).not.toBeNull();
  expect(scrollWidth).toBeLessThanOrEqual(0);

  await tabs.getByRole("tab", { name: "History", exact: true }).click();
  await tabs.getByRole("tab", { name: "Analysis", exact: true }).click();
  await expect(panel.locator("[role=meter]:visible")).toHaveCount(meters);
  expect(await page.evaluate(() => (window as unknown as { __ANALYSES__: () => number }).__ANALYSES__())).toBe(2);
});


test("short-term LUFS highlights and plays the measured section without changing the loop", async ({ page }, testInfo) => {
  await installTauriFixture(page, {
    markers: [
      { id: "intro", name: "Intro", position: { type: "absolute", start: 0 } },
      { id: "bridge", name: "Bridge", position: { type: "absolute", start: 240_000 } },
      { id: "ending", name: "Ending", position: { type: "absolute", start: 480_000 } },
    ],
  });
  await page.addInitScript(() => {
    const original = window.__TAURI_INTERNALS__!.invoke;
    const requests: { command: string; args: unknown }[] = [];
    Object.assign(window, { loudnessRequests: requests });
    window.__TAURI_INTERNALS__!.invoke = async (command, args = {}) => {
      if (command === "apply_batch" || command === "transport_control") requests.push({ command, args });
      if (command === "analyze_project") return {
        revision: 0,
        range: { start_sample: 0, end_sample: 456_000 },
        project_end_sample: 456_000,
        truncated: false,
        fidelity: { status: "full" },
        analysis: {
          sample_rate: 48_000, channels: 2, frames: 456_000,
          loudness: { integrated_lufs: -15, max_short_term_lufs: -12, true_peak_dbtp: -2 },
          spectrum: null,
        },
        short_term_series: { first_frame: 72_000, interval_frames: 24_000,
          values: [-20, -20, -20, -20, -20, -18, null, -14, -12, -12, -12, -12, -12, -12] },
        stereo: null,
      };
      return original(command, args);
    };
  });
  await page.goto("/");
  await page.getByRole("button", { name: /^Empty project/ }).click();
  await openContextPanel(page);
  await page.locator(".context-tabs").getByRole("tab", { name: "Analysis", exact: true }).click();
  await page.locator(".analysis-run").click();
  const chart = page.getByRole("img", { name: "Loudness trend" });
  await expect(chart).toBeVisible();
  await expect(chart.locator(".loudness-trend-section")).toHaveText(["Intro", "Bridge"]);
  await expect(chart.locator(".highlighted")).toHaveText("Bridge");
  await expect(chart.getByText("Target -14")).toBeVisible();
  expect((await chart.locator("path").getAttribute("d"))?.match(/M/g)).toHaveLength(2);
  const plot = await chart.boundingBox();
  const highlight = await chart.locator(".highlighted").boundingBox();
  expect(plot && highlight && (highlight.x - plot.x) / plot.width).toBeCloseTo(240_000 / 456_000, 2);
  await page.locator(".loudness-trend").screenshot({ path: testInfo.outputPath("fixture-highlight.png") });
  await page.getByRole("button", { name: /Bridge is 8.0 LU louder/ }).click();
  await expect.poll(() => page.evaluate(() => Reflect.get(window, "loudnessRequests"))).toEqual([
    { command: "transport_control", args: { action: { action: "seek", sample: 240_000 } } },
    { command: "transport_control", args: { action: { action: "play" } } },
  ]);
});
