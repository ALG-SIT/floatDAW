import { expect, test, type Page } from "@playwright/test";
import { mkdirSync } from "node:fs";
import { join } from "node:path";
import { installTauriFixture } from "./tauriFixture";

async function startHub(page: Page) {
  await installTauriFixture(page);
  await page.addInitScript(() => {
    const ipc = (window as Window & { __TAURI_INTERNALS__?: { invoke: (command: string, args?: Record<string, unknown>) => Promise<unknown> } }).__TAURI_INTERNALS__!;
    const original = ipc.invoke.bind(ipc);
    ipc.invoke = async (command, args) => {
      const scanStatus = { phase: "ready", scan_id: 1, pass_index: 0, remaining_bundles: null,
        stop_reason: null, catalog_revision: 1, discovered: 0, stage: null, error: null };
      if (command === "get_plugin_scan_status") return scanStatus;
      if (command === "get_plugin_catalog") return { plugins: [], status: scanStatus };
      if (command === "get_startup_state") return { phase: "hub" };
      if (command === "get_recent_projects") return [
        { path: "/Music/Jazz.float", name: "Jazz", available: true, last_opened_unix: 0 },
        { path: "/Music/Old.float", name: "Old", available: false, last_opened_unix: 0 },
      ];
      if (command === "list_project_templates") return [
        { id: "fixture-band", name: "Studio Template", description: "Recording setup", kind: "template", required_plugins: [] },
      ];
      if (command === "choose_startup_project") {
        document.documentElement.dataset.startupChoice = JSON.stringify(args);
        return null;
      }
      return original(command, args);
    };
  });
  await page.goto("/");
}

test("startup shows catalog tiles and recent locations without a sidebar", async ({ page }) => {
  await startHub(page);
  await expect(page.getByRole("heading", { name: "Start something new" })).toBeVisible();
  await expect(page.getByRole("button", { name: /Studio Template/ })).toBeVisible();
  const row = page.getByRole("listitem").filter({ hasText: "/Music/Jazz.float" });
  const remove = row.getByRole("button", { name: /Remove from recents/ });
  await expect(remove).toHaveCSS("opacity", "0");
  await row.hover();
  await expect(remove).toHaveCSS("opacity", "1");
  await page.getByRole("button", { name: /Locate/ }).click();
  await expect(page.locator("html")).toHaveAttribute("data-startup-choice", /"kind":"open"/);
});

test("settings search finds rows by description and opens their page", async ({ page }) => {
  await startHub(page);
  await page.getByRole("button", { name: "Settings" }).click();
  const dialog = page.getByRole("dialog", { name: "Settings", exact: true });
  await expect(dialog.getByRole("tab", { name: "ACP", exact: true })).toHaveCount(0);
  await dialog.getByRole("searchbox", { name: "Search settings" }).fill("Undo");
  await expect(dialog.getByRole("tab", { name: "Audio", exact: true })).toHaveCount(0);
  await dialog.getByRole("tab", { name: "General", exact: true }).click();
  await expect(dialog.locator("#settings-terminology")).toBeVisible();
  await expect(dialog.locator("#settings-language")).toHaveCount(0);
});

// Optional fixed-size evidence capture; test fixture paths are never opened.
const evidence = process.env.FLOAT_HUB_EVIDENCE;
if (evidence) {
  for (const theme of ["light", "dark"] as const) {
    test(`capture ${theme} startup and non-AI settings`, async ({ page }) => {
      mkdirSync(evidence, { recursive: true });
      await page.setViewportSize({ width: 1440, height: 900 });
      await page.emulateMedia({ colorScheme: theme });
      await startHub(page);
      await expect(page.locator("html")).toHaveAttribute("data-theme", theme);
      await expect(page.getByRole("button", { name: /Studio Template/ })).toBeVisible();
      await page.screenshot({ path: join(evidence, `hub-${theme}.png`) });
      await page.getByRole("button", { name: "Settings" }).click();
      const dialog = page.getByRole("dialog", { name: "Settings", exact: true });
      for (const [key, label] of [["general", "General"], ["audio", "Audio"], ["editing", "Editing"],
        ["plugins", "Plugins"], ["library", "Loop library"], ["integrations", "External Tool Integrations"]]) {
        await dialog.getByRole("tab", { name: label, exact: true }).click();
        if (key === "plugins") await expect(dialog.getByText("Catalog ready (0 plugins)").first()).toBeVisible();
        await page.mouse.move(0, 0);
        await page.screenshot({ path: join(evidence, `settings-${key}-${theme}.png`) });
      }
    });
  }
}
