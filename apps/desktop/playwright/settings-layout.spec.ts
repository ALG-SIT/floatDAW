import { expect, test } from "@playwright/test";
import { installTauriFixture } from "./tauriFixture";

test.use({ launchOptions: { args: ["--use-angle=swiftshader", "--enable-unsafe-swiftshader"] } });

const SCAN = { phase: "ready", scan_id: 1, pass_index: 0, remaining_bundles: null, stop_reason: null, catalog_revision: 1, discovered: 2, stage: null, error: null };

async function openSettings(page: import("@playwright/test").Page) {
  await page.setViewportSize({ width: 1440, height: 900 });
  await installTauriFixture(page);
  await page.addInitScript((scan) => {
    const ipc = (window as any).__TAURI_INTERNALS__;
    const original = ipc.invoke.bind(ipc);
    (window as any).__dialogCalls = [];
    ipc.invoke = async (command: string, args: any) => {
      if (command === "plugin:dialog|open") { (window as any).__dialogCalls.push(args); return "/Users/test/Plugins"; }
      if (command === "get_app_settings") {
        const s = await original(command, args);
        return { ...s, general: { ...s.general, language: "en" }, library: { ...s.library, loop_folders: ["/Users/test/Loops"] },
          plugins: { ...s.plugins, vst3_paths: ["/Library/Audio/Plug-Ins/VST3"], clap_paths: [], disabled: [] } };
      }
      if (command === "get_startup_state") return { phase: "hub" };
      if (command === "get_recent_projects") return [];
      if (command === "list_project_templates") return [];
      if (command === "set_plugin_preferences") return null;
      if (command === "get_plugin_scan_status") return scan;
      if (command === "get_plugin_catalog") return { plugins: [
        { id: "vst3:Serum", name: "Serum", backend: "vst3", role: "instrument", available: true, enabled: true, bundle_path: "/Library/Audio/Plug-Ins/VST3/Serum.vst3" }], status: scan };
      if (command === "get_embedding_model_status") return { installed: false, downloadable: true, downloading: false, downloaded_bytes: 0, total_bytes: 1.62e9, error: null };
      if (command === "list_ai_models") return [{ id: "m" }];
      return original(command, args);
    };
  }, SCAN);
  await page.goto("/");
  await page.getByRole("button", { name: /Settings|設定/ }).first().click();
  const dialog = page.locator(".settings-dialog");
  await dialog.waitFor();
  return dialog;
}

test("settings keeps a fixed 900px width on every tab and has no editing tab", async ({ page }) => {
  const dialog = await openSettings(page);
  await expect(dialog.locator("button[data-tab='editing']")).toHaveCount(0);
  for (const tab of ["general", "audio", "update", "plugins", "library", "ai", "integrations"]) {
    await dialog.locator(`button[data-tab='${tab}']`).click();
    await page.waitForTimeout(150);
    const m = await page.evaluate(() => {
      const d = document.querySelector(".settings-dialog") as HTMLElement;
      const c = document.querySelector(".settings-content") as HTMLElement;
      return { width: d.getBoundingClientRect().width, clipped: c.scrollWidth > c.clientWidth + 1 };
    });
    expect(m.width, tab).toBe(900);
    expect(m.clipped, tab).toBe(false);
  }
});

test("plugin search paths are added with the OS folder picker, and there is no insert button", async ({ page }) => {
  const dialog = await openSettings(page);
  await dialog.locator("button[data-tab='plugins']").click();
  await expect(dialog.getByText("Serum", { exact: true })).toBeVisible();
  await expect(dialog.locator(".btn-insert-plugin")).toHaveCount(0);
  await dialog.locator(".plugins-paths-details summary").click();
  await expect(dialog.locator(".plugins-path-input")).toHaveCount(0);
  const add = dialog.getByRole("button", { name: "Add folder…" });
  await expect(add).toHaveCount(2);
  await add.first().click();
  await expect(dialog.locator(".plugins-path-text", { hasText: "/Users/test/Plugins" })).toBeVisible();
  expect(await page.evaluate(() => (window as any).__dialogCalls[0].options.directory)).toBe(true);
});

test("loop analysis is flat rows and the compatible-endpoint buttons are laid out left/right", async ({ page }) => {
  const dialog = await openSettings(page);
  await dialog.locator("button[data-tab='library']").click();
  const group = dialog.locator(".settings-group").filter({ hasText: "Loop analysis" }).last();
  await expect(dialog.locator(".settings-model-download, .settings-loop-analysis")).toHaveCount(0);
  await expect(group.locator(".settings-row").first()).toBeVisible();
  await dialog.locator("button[data-tab='ai']").click();
  await page.locator(".aiP-add").click();
  const form = page.locator(".aiP-compatible");
  await form.waitFor();
  await form.getByRole("textbox", { name: "Name", exact: true }).fill("Local");
  await form.getByRole("textbox", { name: /Base URL/ }).fill("http://127.0.0.1:8000/v1");
  const box = async (name: string) => (await form.getByRole("button", { name, exact: true }).boundingBox())!;
  const test = await box("Test connection"), cancel = await box("Cancel"), add = await box("Add");
  expect(test.x).toBeLessThan(cancel.x);
  expect(cancel.x).toBeLessThan(add.x);
  expect(Math.abs(test.y - add.y)).toBeLessThan(12);
  await expect(form.getByText("Not tested")).toBeVisible();
  await expect(form.getByRole("button", { name: "Add", exact: true })).toBeEnabled(); // テスト成功は不要
});
