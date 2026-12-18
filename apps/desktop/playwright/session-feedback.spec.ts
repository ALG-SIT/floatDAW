import { runNativeMenuCommand } from "./workspaceHelpers";
import { expect, test } from "@playwright/test";
import { installTauriFixture } from "./tauriFixture";
import type { Page } from "@playwright/test";

test.use({ launchOptions: { args: ["--use-angle=swiftshader", "--enable-unsafe-swiftshader"] } });

async function deferOperation(page: Page, deferredCommand: "save_project" | "export_audio") {
  await installTauriFixture(page);
  await page.addInitScript((deferredCommand: "save_project" | "export_audio") => {
    const original = window.__TAURI_INTERNALS__!.invoke;
    window.__TAURI_INTERNALS__!.invoke = async (command, args) => {
      // 書き出し先は手入力ではなくOSの保存ダイアログで選ぶ。
      if (command === "plugin:dialog|save") return "/tmp/fixture-output.wav";
      if (command === deferredCommand) {
        await new Promise<void>(resolve => window.addEventListener("finish-operation", () => resolve(), { once: true }));
        if (command === "export_audio") throw new Error("Cannot write test output");
      }
      return original(command, args);
    };
  }, deferredCommand);
}

test("saving keeps the timeline in place until completion", async ({ page }) => {
  await deferOperation(page, "save_project");
  await page.goto("/");
  await page.getByRole("button", { name: /^Empty project/ }).click();
  const timeline = page.locator(".timeline-section");
  const before = await timeline.boundingBox();
  await runNativeMenuCommand(page, "project.save");
  await expect(page.locator('.status-save [role="status"]')).toContainText("Saving");
  expect(await timeline.boundingBox()).toEqual(before);
  await page.evaluate(() => window.dispatchEvent(new Event("finish-operation")));
  await expect(page.locator('.status-save [role="status"]')).toContainText("Saved");
});

for (const height of [720, 640]) {
  test(`export errors keep controls in place and allow retry at ${height}px`, async ({ page }) => {
    await page.setViewportSize({ width: 1280, height });
    await deferOperation(page, "export_audio");
    await page.goto("/");
    await page.getByRole("button", { name: /^Empty project/ }).click();
    await runNativeMenuCommand(page, "transport.export");
    await page.getByRole("button", { name: "Browse...", exact: true }).click();
    await expect(page.locator("#export-output-path")).toHaveValue("/tmp/fixture-output.wav");
    const start = page.getByRole("button", { name: "Start Export", exact: true });
    const position = await start.boundingBox();
    await page.screenshot({ path: `../../artifacts/ux-session/export-ready-${height}.png` });
    await start.click();
    await expect(page.getByRole("progressbar", { name: "Export Audio" })).toBeVisible();
    const progressBounds = await page.getByRole("progressbar", { name: "Export Audio" }).boundingBox();
    if (!position || !progressBounds) throw new Error("Export controls must have visible bounds");
    expect(progressBounds.y + progressBounds.height).toBeLessThanOrEqual(position.y);
    expect(await start.boundingBox()).toEqual(position);
    await page.screenshot({ path: `../../artifacts/ux-session/export-working-${height}.png` });
    await page.evaluate(() => window.dispatchEvent(new Event("finish-operation")));
    await expect(page.locator(".export-error")).toContainText("Cannot write test output");
    await expect(start).toBeEnabled();
    expect(await start.boundingBox()).toEqual(position);
    await page.screenshot({ path: `../../artifacts/ux-session/export-error-${height}.png` });
    await start.click();
    await expect(page.getByRole("progressbar", { name: "Export Audio" })).toBeVisible();
    expect(await start.boundingBox()).toEqual(position);
    await page.evaluate(() => window.dispatchEvent(new Event("finish-operation")));
    await expect(page.locator(".export-error")).toContainText("Cannot write test output");
    await expect(start).toBeEnabled();
  });
}

test("recording and global errors do not shift the timeline", async ({ page }) => {
  await installTauriFixture(page);
  await page.addInitScript(() => {
    const original = window.__TAURI_INTERNALS__!.invoke;
    let recording = false;
    window.__TAURI_INTERNALS__!.invoke = async (command, args) => {
      if (command === "apply_batch") { recording = true; throw new Error("Test edit failed"); }
      const result = await original(command, args);
      if (command === "query_state" && recording) {
        const state = result as { recording: object };
        return { ...state, recording: { ...state.recording, recording: true, preview_frames: 48000 } };
      }
      return result;
    };
  });
  await page.goto("/");
  await page.getByRole("button", { name: /^Empty project/ }).click();
  const bounds = await page.locator(".timeline-section").boundingBox();
  await page.getByTestId("add-track").click();
  await page.getByTestId("add-track-audio-choice").click();
  await expect(page.locator(".session-notices [role=alert]")).toContainText("Test edit failed");
  expect(await page.locator(".timeline-section").boundingBox()).toEqual(bounds);
  await page.getByRole("dialog").getByRole("button", { name: "Close", exact: true }).click();
  await runNativeMenuCommand(page, "project.save");
  await expect(page.locator(".status-bar .recording-preview")).toContainText("REC 00:01.0");
  expect(await page.locator(".timeline-section").boundingBox()).toEqual(bounds);
});

test("import stays in the footer and cancellation leaves the arrangement in place", async ({ page }) => {
  await installTauriFixture(page);
  await page.addInitScript(() => {
    const original = window.__TAURI_INTERNALS__!.invoke;
    let rejectImport: ((reason: Error) => void) | undefined;
    window.__TAURI_INTERNALS__!.invoke = async (command, args) => {
      if (command === "pick_import_files") return ["/tmp/Long recording for the import status.wav"];
      if (command === "import_media_new_track") return new Promise((_resolve, reject) => { rejectImport = reject; });
      if (command === "cancel_import") { rejectImport?.(new Error("Import cancelled")); return null; }
      return original(command, args);
    };
  });
  await page.goto("/");
  await page.getByRole("button", { name: /^Empty project/ }).click();
  const timeline = page.locator(".timeline-section");
  const before = await timeline.boundingBox();
  await page.getByTestId("empty-timeline-import").click();
  await expect(page.locator(".status-bar .import-activity")).toContainText("Long recording");
  await expect(page.locator(".status-bar .progress-ring.is-indeterminate")).toBeVisible();
  await expect(page.getByRole("button", { name: "Play", exact: true })).toBeEnabled();
  expect(await timeline.boundingBox()).toEqual(before);
  await page.screenshot({ path: "../../artifacts/ux-session/import-working.png" });
  await page.locator(".import-cancel-button").click();
  await expect(page.locator(".import-activity")).toHaveCount(0);
  await expect(page.locator(".session-notices [role=alert]")).toContainText("Import cancelled");
  expect(await timeline.boundingBox()).toEqual(before);
  await expect(page.getByTestId("empty-timeline-import")).toBeEnabled();
});

test("empty-project actions remain reachable above a tall mixer", async ({ page }) => {
  await installTauriFixture(page);
  await page.setViewportSize({ width: 1280, height: 720 });
  await page.goto("/");
  await page.getByRole("button", { name: /^Empty project/ }).click();
  const viewport = (await page.locator(".timeline-viewport").boundingBox())!;
  const prompt = (await page.locator(".empty-timeline-inner").boundingBox())!;
  expect(prompt.y).toBeGreaterThanOrEqual(viewport.y);
  expect(prompt.y + prompt.height).toBeLessThanOrEqual(viewport.y + viewport.height);
  const action = page.getByTestId("empty-timeline-ai");
  await action.scrollIntoViewIfNeeded();
  const box = (await action.boundingBox())!;
  expect(box.y + box.height).toBeLessThanOrEqual(viewport.y + viewport.height);
  await page.screenshot({ path: "../../artifacts/ux-session/empty-actions.png" });
  await action.click();
  await expect(page.locator(".partner-panel")).toBeVisible();
});
