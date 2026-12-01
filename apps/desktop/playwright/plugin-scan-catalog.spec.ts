import { expect, test } from "@playwright/test";
import { installTauriFixture } from "./tauriFixture";

test.use({ launchOptions: { args: ["--use-angle=swiftshader", "--enable-unsafe-swiftshader"] } });

test("a completed startup scan refreshes the live mixer plug-in catalog", async ({ page }) => {
  await installTauriFixture(page);
  await page.addInitScript(() => {
    const internals = window.__TAURI_INTERNALS__!;
    const invoke = internals.invoke;
    let workerFinished = false;
    let statusPolls = 0;
    let catalogReads = 0;
    const discoveredPlugin = {
      id: "vst3:Scan Arrival",
      backend: "vst3",
      name: "Scan Arrival",
      role: "effect",
      available: true,
      enabled: true,
      bundle_path: "/Library/Audio/Plug-Ins/VST3/Scan Arrival.vst3",
    };
    internals.invoke = async (command, args) => {
      if (command === "get_plugin_scan_status") {
        statusPolls += 1;
        return {
          phase: "timed_out",
          worker_running: !workerFinished,
          scan_id: 29,
          catalog_revision: workerFinished ? 2 : 1,
          discovered: workerFinished ? 1 : 0,
          stage: workerFinished ? null : "validating",
          error: workerFinished ? null : "Scan exceeded the status deadline",
        };
      }
      if (command === "get_plugin_catalog") {
        catalogReads += 1;
        return {
          plugins: workerFinished ? [discoveredPlugin] : [],
          status: {
            phase: workerFinished ? "ready" : "timed_out",
            worker_running: !workerFinished,
            scan_id: 29,
            catalog_revision: workerFinished ? 2 : 1,
            discovered: workerFinished ? 1 : 0,
            stage: workerFinished ? null : "validating",
            error: workerFinished ? null : "Scan exceeded the status deadline",
          },
        };
      }
      return invoke(command, args);
    };
    Object.assign(window, {
      __finishPluginScanWorker: () => { workerFinished = true; },
      __pluginScanCounts: () => ({ statusPolls, catalogReads }),
    });
  });

  await page.goto("/");

  const startEmptyProject = page.getByRole("button", { name: /^Empty project/ });
  if (await startEmptyProject.count()) await startEmptyProject.click();
  await page.getByTestId("add-track").click();
  await page.getByTestId("add-track-audio-choice").click();
  await page.locator(".channel-strip .inserts-add-btn").click();
  const picker = page.locator(".plugin-catalog-browser");
  await picker.getByRole("textbox").fill("Scan Arrival");
  await expect(picker.locator(".plugin-browser-empty")).toBeVisible();
  const countsBefore = await page.evaluate(() => (window as Window & { __pluginScanCounts: () => { statusPolls: number; catalogReads: number } }).__pluginScanCounts());
  await expect.poll(async () => {
    const counts = await page.evaluate(() => (window as Window & { __pluginScanCounts: () => { statusPolls: number; catalogReads: number } }).__pluginScanCounts());
    return counts.statusPolls > countsBefore.statusPolls;
  }).toBe(true);
  const countsWhileRunning = await page.evaluate(() => (window as Window & { __pluginScanCounts: () => { statusPolls: number; catalogReads: number } }).__pluginScanCounts());
  expect(countsWhileRunning.catalogReads).toBe(countsBefore.catalogReads);

  await page.evaluate(() => (window as Window & { __finishPluginScanWorker: () => void }).__finishPluginScanWorker());
  await expect.poll(async () => {
    const counts = await page.evaluate(() => (window as Window & { __pluginScanCounts: () => { statusPolls: number; catalogReads: number } }).__pluginScanCounts());
    return counts.statusPolls > countsBefore.statusPolls && counts.catalogReads > countsBefore.catalogReads;
  }).toBe(true);
  await expect(picker.getByRole("button", { name: /Scan Arrival/ })).toBeVisible();
  expect(await picker.locator(".plugin-browser-group button").count()).toBe(1);
});
