import { expect, test } from "@playwright/test";
import { installTauriFixture } from "./tauriFixture";
import { openContextPanel } from "./workspaceHelpers";

test.use({ launchOptions: { args: ["--use-angle=swiftshader", "--enable-unsafe-swiftshader"] } });

test("mix analysis is visual and survives leaving and returning to the tab", async ({ page }, testInfo) => {
  await installTauriFixture(page);
  await page.addInitScript(() => {
    const original = window.__TAURI_INTERNALS__!.invoke;
    let analyses = 0;
    (window as unknown as { __ANALYSES__: () => number }).__ANALYSES__ = () => analyses;
    window.__TAURI_INTERNALS__!.invoke = async (command, args = {}) => {
      if (command === "analyze_project") {
        analyses++;
        const state = await original("query_state", {}) as { revision: number };
        return {
          revision: state.revision,
          range: { start_sample: 0, end_sample: 480_000 },
          project_end_sample: 480_000,
          truncated: false,
          fidelity: { status: "full" },
          analysis: {
            sample_rate: 48_000,
            channels: 2,
            frames: 480_000,
            loudness: { integrated_lufs: -9.2, max_short_term_lufs: -7.5, true_peak_dbtp: 0.4 },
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
  const range = await controls.locator(".analysis-scope").boundingBox();
  const run = await controls.locator(".analysis-run").boundingBox();
  expect(range?.y).toBe(run?.y);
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
  await page.screenshot({ path: testInfo.outputPath("analysis-visual.png") });
  const box = await panel.boundingBox();
  const scrollWidth = await panel.evaluate((node) => node.scrollWidth - node.clientWidth);
  expect(box).not.toBeNull();
  expect(scrollWidth).toBeLessThanOrEqual(0);

  await tabs.getByRole("tab", { name: "History", exact: true }).click();
  await tabs.getByRole("tab", { name: "Analysis", exact: true }).click();
  await expect(panel.locator("[role=meter]:visible")).toHaveCount(meters);
  expect(await page.evaluate(() => (window as unknown as { __ANALYSES__: () => number }).__ANALYSES__())).toBe(1);
});
