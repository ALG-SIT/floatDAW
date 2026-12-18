import { expect, test, type Page } from "@playwright/test";
import { mkdirSync } from "node:fs";
import { join } from "node:path";
import { installTauriFixture } from "./tauriFixture";

async function startHub(page: Page, providerFixture: false | "add" | "remove" | "edit" = false, parity = false) {
  await installTauriFixture(page);
  await page.addInitScript(({ providerFixture, parity }) => {
    const ipc = (window as Window & { __TAURI_INTERNALS__?: { invoke: (command: string, args?: Record<string, unknown>) => Promise<unknown> } }).__TAURI_INTERNALS__!;
    const original = ipc.invoke.bind(ipc);
    ipc.invoke = async (command, args) => {
      if (parity && command === "get_app_settings") {
        const settings = await original(command, args) as import("../src/types").AppSettings;
        return { ...settings, general: { ...settings.general, language: "ja" } };
      }
      if (parity && ["app_update_status", "check_app_update", "download_app_update", "apply_app_update"].includes(command)) {
        document.documentElement.dataset.updateAction = command;
        const offer = command === "app_update_status" ? null
          : { version: "0.5.0", notes: null, verified: command === "download_app_update" };
        return { current_version: "0.4.0", unavailable: null, offer };
      }
      if (providerFixture) {
        const data = document.documentElement.dataset;
        if (command === "list_ai_models") return [{ id: "fixture-chat" }];
        if (command === "save_ai_secret") { data.fixtureKey = "present"; return; }
        if (command === "delete_ai_secret") {
          if ((providerFixture === "remove" || providerFixture === "edit") && JSON.stringify(args).includes("old.example")) {
            if (data.failedDelete !== "once") { data.failedDelete = "once"; throw new Error("fixture keychain busy"); }
          }
          data.fixtureKey = "removed"; return;
        }
        if (command === "get_app_settings" && providerFixture !== "add") {
          const settings = await original(command, args) as import("../src/types").AppSettings;
          return { ...settings, ai: { ...settings.ai, connections: [{ name: "Saved fixture", provider: { open_ai_compatible: { id: "606c4313-a389-4eae-8c10-14967a15cc58", endpoint: "https://old.example/v1" } } }] } };
        }
      }
      const scanStatus = { phase: "ready", scan_id: 1, pass_index: 0, remaining_bundles: null,
        stop_reason: null, catalog_revision: 1, discovered: 0, stage: null, error: null };
      if (command === "get_plugin_scan_status") return scanStatus;
      if (command === "get_plugin_catalog") return { plugins: [], status: scanStatus };
      if (command === "get_startup_state") return { phase: "hub" };
      if (command === "get_recent_projects") return [
        { path: "/Music/Jazz.float", name: "Jazz", available: true, last_opened_unix: Math.floor(Date.now() / 1000) - 300 },
        { path: "/Music/Old.float", name: "Old", available: false, last_opened_unix: 0 },
      ];
      if (command === "list_project_templates") return parity ? ["recording", "beat", "mixing"].map(key => ({
        id: `factory:${key}`, name: key, factory_key: key, description: "", kind: "template", required_plugins: [],
      })) : [
        { id: "fixture-band", name: "Studio Template", description: "Recording setup", kind: "template", required_plugins: [] },
      ];
      if (command === "choose_startup_project") {
        document.documentElement.dataset.startupChoice = JSON.stringify(args);
        return null;
      }
      if (command === "remove_recent_project") {
        document.documentElement.dataset.removedRecent = JSON.stringify(args);
        return null;
      }
      return original(command, args);
    };
  }, { providerFixture, parity });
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

test("startup search keeps the focus indicator on its single outer frame", async ({ page }) => {
  await startHub(page);
  const frame = page.locator(".startup-hub-search-bar");
  const search = frame.getByRole("searchbox");
  await search.focus();
  await expect(search).toHaveCSS("border-top-width", "0px");
  await expect(search).toHaveCSS("background-color", "rgba(0, 0, 0, 0)");
  await expect(search).toHaveCSS("outline-style", "none");
  await expect(frame).toHaveCSS("border-top-width", "1px");
});

for (const theme of ["light", "dark"] as const) {
  test(`recent-project row highlights once and only forgets its entry (${theme})`, async ({ page }) => {
    await page.emulateMedia({ colorScheme: theme });
    await startHub(page);
    await expect(page.locator("html")).toHaveAttribute("data-theme", theme);
    const row = page.getByRole("listitem").filter({ hasText: "/Music/Jazz.float" });
    const open = row.locator(".startup-hub-recent-open-btn");
    const remove = row.getByRole("button", { name: "Remove from recents: Jazz" });
    await expect(remove).toHaveAttribute("title", "Remove from recents (keeps the project files)");
    await expect(remove.locator('[data-icon="delete"]')).toBeAttached();
    const label = row.locator(".startup-hub-recent-name");
    const date = row.locator(".hub-recent-time");
    await date.hover();
    const background = await row.evaluate(node => getComputedStyle(node).backgroundColor);
    expect(background).not.toEqual("rgba(0, 0, 0, 0)");
    for (const area of [label, row.locator(".startup-hub-recent-path"), remove, date]) {
      await area.hover();
      await expect(row).toHaveCSS("background-color", background);
      await expect(open).toHaveCSS("background-color", "rgba(0, 0, 0, 0)");
      await expect(remove).toHaveCSS("background-color", "rgba(0, 0, 0, 0)");
    }
    const { x, y, width, height } = (await page.locator("#hub-recent-title").boundingBox())!;
    await page.mouse.move(x + 1, y + height / 2);
    await page.mouse.down();
    await page.mouse.move(x + Math.min(width - 1, 50), y + height / 2, { steps: 8 });
    await page.mouse.up();
    expect(await page.evaluate(() => window.getSelection()?.toString())).toBe("");
    await date.hover();
    await remove.hover();
    await page.screenshot({ path: test.info().outputPath(`recent-hover-${theme}.png`) });
    await remove.click();
    await expect(page.locator("html")).toHaveAttribute("data-removed-recent", '{"path":"/Music/Jazz.float"}');
    await expect(row).toHaveCount(0);
    await expect(page.getByRole("listitem").filter({ hasText: "/Music/Old.float" })).toBeVisible();
    await expect(page.locator("html")).not.toHaveAttribute("data-startup-choice", /.+/);
  });
}

test("settings search finds rows by description and opens their page", async ({ page }) => {
  await startHub(page);
  await page.getByRole("button", { name: "Settings" }).click();
  const dialog = page.getByRole("dialog", { name: "Settings", exact: true });
  await expect(dialog.getByRole("tab", { name: "ACP", exact: true })).toHaveCount(0);
  const search = dialog.getByRole("searchbox", { name: "Search settings" });
  await search.fill("explanations");
  await expect(search).toHaveCSS("border-top-width", "0px");
  await expect(search).toHaveCSS("background-color", "rgba(0, 0, 0, 0)");
  await expect(search).toHaveCSS("outline-style", "none");
  await expect(dialog.locator(".settings-search")).toHaveCSS("border-top-width", "1px");
  await expect(dialog.getByRole("tab", { name: "Audio", exact: true })).toHaveCount(0);
  await dialog.getByRole("tab", { name: "General", exact: true }).click();
  await expect(dialog.locator("#settings-terminology")).toBeVisible();
  await expect(dialog.locator("#settings-language")).toHaveCount(0);
});

test("settings theme segmented buttons stay on a single line in Japanese", async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 800 });
  await startHub(page);
  await page.getByRole("button", { name: "Settings" }).click();
  await page.getByRole("dialog", { name: "Settings", exact: true }).locator("#settings-language").selectOption("ja");
  const dialog = page.getByRole("dialog", { name: "設定", exact: true });
  const segments = dialog.locator("#settings-theme");
  const buttons = segments.getByRole("button");
  await expect(buttons).toHaveCount(3);
  await expect(buttons.nth(0)).toHaveText("ライト");
  await expect(buttons.nth(1)).toHaveText("ダーク");
  await expect(buttons.nth(2)).toHaveText("システムに合わせる");

  const metrics = await segments.evaluate(group => {
    const groupRect = group.getBoundingClientRect();
    const rowRect = group.closest(".settings-row")!.getBoundingClientRect();
    return {
      groupRight: groupRect.right,
      rowRight: rowRect.right,
      buttons: Array.from(group.querySelectorAll("button")).map(button => {
        const range = document.createRange();
        range.selectNodeContents(button);
        const textRects = Array.from(range.getClientRects()).filter(rect => rect.width > 0 && rect.height > 0);
        const buttonRect = button.getBoundingClientRect();
        return {
          text: button.textContent,
          lineCount: new Set(textRects.map(rect => Math.round(rect.top))).size,
          top: Math.round(buttonRect.top),
          height: Math.round(buttonRect.height),
          overflowX: button.scrollWidth > button.clientWidth + 1,
        };
      }),
    };
  });

  expect(metrics.groupRight).toBeLessThanOrEqual(metrics.rowRight + 1);
  expect(new Set(metrics.buttons.map(button => button.top)).size).toBe(1);
  for (const button of metrics.buttons) {
    expect(button.lineCount, `${button.text} should stay on a single line`).toBe(1);
    expect(button.overflowX, `${button.text} should not clip horizontally`).toBe(false);
  }
});

for (const theme of ["light", "dark"] as const) {
  test(`v6 geometry and project / app update actions (${theme})`, async ({ page }) => {
    await page.setViewportSize({ width: 980, height: 840 });
    await page.emulateMedia({ colorScheme: theme });
    await startHub(page, false, true);
    const tiles = page.locator(".hub-tile");
    await expect(tiles).toHaveText(["空のプロジェクト", "レコーディング", "ビート制作", "ミキシング", "サンプル"]);
    const geometry = await tiles.evaluateAll(nodes => nodes.map(node => {
      const { x, y, width, height } = node.getBoundingClientRect();
      return { x, y, width, height };
    }));
    expect(geometry.map(({ width, height }) => [width, height])).toEqual(Array.from({ length: 5 }, () => [180, 86]));
    expect(new Set(geometry.map(({ y }) => y)).size).toBe(1);
    expect(geometry[1].x - geometry[0].x - geometry[0].width).toBe(8);
    const row = page.getByRole("listitem").filter({ hasText: "/Music/Jazz.float" });
    expect((await row.boundingBox())?.height).toBe(53);
    const evidence = process.env.FLOAT_HUB_PARITY_EVIDENCE;
    await row.hover();
    if (evidence) {
      mkdirSync(evidence, { recursive: true });
      await page.screenshot({ path: join(evidence, `project-${theme}.png`) });
    }
    await page.getByTestId("action-open-project").click();
    await expect(page.locator("html")).toHaveAttribute("data-startup-choice", /"kind":"open"/);
    await page.setViewportSize({ width: 1150, height: 850 });
    await page.getByRole("button", { name: "設定", exact: true }).click();
    const dialog = page.getByRole("dialog", { name: "設定", exact: true });
    await dialog.getByRole("tab", { name: "アップデート", exact: true }).click();
    await expect(dialog.getByRole("heading", { name: "Float DAW" })).toBeVisible();
    await expect(dialog.getByRole("heading", { name: "アップデート", exact: true })).toHaveCount(0);
    await expect(dialog.locator(".app-update-version img")).toBeVisible();
    const card = dialog.locator(".app-update-card");
    const check = card.getByRole("button", { name: "更新を確認", exact: true });
    await expect(check).toBeEnabled();
    const update = await card.boundingBox();
    expect(update?.width).toBe(636); // 全タブ900px固定（以前はアップデートだけ1042px）
    expect(update?.height).toBe(129);
    console.log(JSON.stringify({ theme, tiles: geometry, recentHeight: 53, update }));
    if (evidence) await dialog.screenshot({ path: join(evidence, `update-${theme}.png`) });
    await check.click();
    await expect(page.locator("html")).toHaveAttribute("data-update-action", "check_app_update");
    await card.getByRole("button", { name: "ダウンロード", exact: true }).click();
    await expect(page.locator("html")).toHaveAttribute("data-update-action", "download_app_update");
    const apply = card.getByRole("button", { name: "保存して再起動", exact: true });
    await expect(apply).toBeEnabled();
    if (evidence) await dialog.screenshot({ path: join(evidence, `update-ready-${theme}.png`) });
    await apply.click();
    await expect(page.locator("html")).toHaveAttribute("data-update-action", "apply_app_update");
    await dialog.getByRole("button", { name: "閉じる", exact: true }).click();
    await expect(dialog).toBeHidden();
  });
}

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
      for (const [key, label] of [["general", "General"], ["audio", "Audio"],
        ["plugins", "Plugins"], ["library", "Loop library"], ["integrations", "External Tool Integrations"]]) {
        await dialog.getByRole("tab", { name: label, exact: true }).click();
        if (key === "plugins") await expect(dialog.getByText("Catalog ready (0 plugins)").first()).toBeVisible();
        await page.mouse.move(0, 0);
        await page.screenshot({ path: join(evidence, `settings-${key}-${theme}.png`) });
      }
    });
  }
}


test("startup saves a tested compatible connection without removing its key", async ({ page }) => {
  await startHub(page, "add");
  await page.getByRole("button", { name: "Settings", exact: true }).click();
  await page.getByRole("tab", { name: "AI Partner", exact: true }).click();
  await page.getByRole("button", { name: /Add compatible endpoint/ }).click();
  const form = page.getByRole("dialog", { name: "Add compatible endpoint…" });
  await form.getByRole("textbox", { name: "Name", exact: true }).fill("Studio fixture");
  await form.getByRole("textbox", { name: /Base URL/ }).fill("https://studio.example/v1");
  await form.getByLabel("API key (optional)").fill("fixture-only");
  await form.getByRole("button", { name: "Test connection" }).click();
  await form.getByRole("button", { name: "Add", exact: true }).click();
  await expect(form).toBeHidden({ timeout: 3000 });
  await expect(page.locator("html")).toHaveAttribute("data-fixture-key", "present");
  await expect(page.getByText("Studio fixture", { exact: true })).toBeVisible();
});

for (const operation of ["remove", "edit"] as const) test(`startup can retry compatible key cleanup during ${operation}`, async ({ page }) => {
  await startHub(page, operation);
  await page.getByRole("button", { name: "Settings", exact: true }).click();
  await page.getByRole("tab", { name: "AI Partner", exact: true }).click();
  const row = page.locator(".aiP-entry").filter({ hasText: "Saved fixture" });
  await row.getByRole("button", { name: "Change", exact: true }).click();
  const form = page.getByRole("dialog", { name: "Change", exact: true });
  if (operation === "edit") {
    await form.getByRole("textbox", { name: /Base URL/ }).fill("https://new.example/v1");
    await form.getByRole("button", { name: "Test connection" }).click();
  }
  const action = form.getByRole("button", { name: operation === "edit" ? "Save" : "Remove", exact: true });
  await action.click();
  await expect(form.getByRole("alert")).toBeVisible({ timeout: 3000 });
  await expect(row.getByText(/old\.example/)).toBeVisible({ timeout: 3000 });
  await action.click();
  await expect(form).toBeHidden();
  await expect(page.locator("html")).toHaveAttribute("data-fixture-key", "removed");
  if (operation === "edit") await expect(row.getByText(/new\.example/)).toBeVisible();
  else await expect(row).toHaveCount(0);
});
