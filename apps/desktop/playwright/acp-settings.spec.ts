import { expect, test } from "@playwright/test";
import { mkdirSync } from "node:fs";
import { join } from "node:path";
import { installTauriFixture } from "./tauriFixture";
import { openAgentSetup, openContextPanel, runNativeMenuCommand } from "./workspaceHelpers";
import type { AppSettings } from "../src/types";

test.use({ viewport: { width: 1150, height: 850 }, launchOptions: { args: ["--use-angle=swiftshader", "--enable-unsafe-swiftshader"] } });

for (const theme of ["light", "dark"] as const) test(`checks ACP usage and stages a managed update without reconnecting (${theme})`, async ({ page }, info) => {
  await installTauriFixture(page);
  await page.addInitScript(theme => {
    const ipc = window.__TAURI_INTERNALS__!;
    const invoke = ipc.invoke.bind(ipc);
    const actions: { action: string; agent?: string; version?: string }[] = [];
    let connected = false;
    let installed = false;
    window.addEventListener("fixture-disconnect", () => { connected = false; });
    ipc.invoke = async (method, args = {}) => {
      if (method === "get_app_settings") {
        const settings = await invoke<AppSettings>(method, args);
        return { ...settings, general: { ...settings.general, theme } };
      }
      if (method === "fixture-acp-actions") return actions;
      if (method !== "acp_request") return invoke(method, args);
      const request = args.request as typeof actions[number];
      if (request.action !== "poll") actions.push(request);
      if (request.action === "connect") { connected = true; return { connection: "fixture", session_id: "s", initialize: {}, session: {} }; }
      if (request.action === "poll") return { connected, events: [] };
      if (request.action === "usage" || request.action === "usage_refresh") {
        if (!connected || request.agent !== "codex") throw new Error("Unexpected offline usage request");
        return { context: { used: 18240, size: 100000 }, quota_supported: true, quota_refresh_supported: true, meters: [
          { pool: "Plan", label: "5-hour window", used_percent: 34, resets_at: "2100-01-01T03:00:00Z" },
          { pool: "Plan", label: "Weekly window", used_percent: 47, resets_at: "2100-01-02T03:00:00Z" },
        ] };
      }
      if (request.agent !== "codex") return { source: "external" };
      if (request.action === "update_adapter" && request.version === "2.16.1") installed = true;
      return { source: "managed", default_version: "2.2.2", active_version: connected ? "2.2.2" : null,
        installed_version: installed ? "2.16.1" : null, update_version: installed ? null : "2.16.1" };
    };
  }, theme);
  const actions = () => page.evaluate(() => window.__TAURI_INTERNALS__!.invoke<{ action: string; agent?: string }[]>("fixture-acp-actions"));
  await page.goto("/");
  await page.getByRole("button", { name: /^Empty project/ }).click();
  await openContextPanel(page);
  await openAgentSetup(page, "Codex");
  const panel = page.locator(".acp-panel:visible");
  await panel.getByRole("button", { name: "Connect Codex" }).click();
  await expect(panel.getByRole("button", { name: "Connect Codex" })).toHaveCount(0);
  await runNativeMenuCommand(page, "view.settings");
  const dialog = page.getByRole("dialog", { name: "Settings", exact: true });
  await dialog.getByRole("tab", { name: "AI Partner", exact: true }).click();
  const section = dialog.locator("#aiP-acp");
  await expect(section.getByRole("heading", { name: "ACP connections" })).toBeVisible();
  const usage = section.getByTestId("acp-usage-codex");
  await expect(usage).toContainText("Session context: 18,240 / 100,000 tokens");
  await expect(usage).toContainText("47% used");
  await expect(usage.getByRole("progressbar")).toHaveCount(2);
  const meterBars = await usage.getByRole("progressbar").evaluateAll(bars => bars.map(bar => ({ x: bar.getBoundingClientRect().x, w: bar.getBoundingClientRect().width })));
  expect(meterBars[0]).toEqual(meterBars[1]);
  await expect(section.locator(".aiP-acp-usage")).toHaveCount(1);
  await expect(section.getByRole("button", { name: "Check adapter versions" })).toBeEnabled();
  const geometry = await section.locator(".aiP-acp-row").evaluateAll(rows => rows.map(row => ({
    height: row.getBoundingClientRect().height,
    lead: row.querySelector(".aiP-acp-name")?.getBoundingClientRect().left,
    overflow: row.scrollWidth - row.clientWidth,
  })));
  expect(geometry).toHaveLength(4);
  expect(new Set(geometry.map(row => row.lead)).size).toBe(1);
  expect(geometry.every(row => row.height === 51 && row.overflow === 0)).toBe(true);
  const width = (await section.boundingBox())?.width;
  // 設定画面は全タブ900px固定（本文の幅は636px）。
  expect(width).toBe(636);
  const refresh = section.getByRole("button", { name: "Refresh quota" });
  const initialRefreshes = (await actions()).filter(x => x.action === "usage_refresh").length;
  await refresh.click();
  await expect.poll(async () => (await actions()).filter(x => x.action === "usage_refresh").length).toBe(initialRefreshes + 1);
  await expect(refresh).toBeEnabled();
  console.log(JSON.stringify({ theme, width, geometry, meterBars }));
  await section.screenshot({ path: info.outputPath(`acp-usage-${theme}.png`) });
  if (process.env.FLOAT_HUB_PARITY_EVIDENCE) {
    const evidence = process.env.FLOAT_HUB_PARITY_EVIDENCE;
    mkdirSync(evidence, { recursive: true });
    await dialog.screenshot({ path: join(evidence, `acp-${theme}.png`) });
  }
  await section.getByRole("button", { name: "Update Codex adapter…" }).click();
  const confirm = page.getByRole("dialog", { name: "Update Codex adapter…" });
  await expect(confirm).toContainText("2.2.2 → 2.16.1");
  await expect(confirm).toContainText("The current session stays open.");
  expect((await actions()).filter(x => x.action === "update_adapter")).toHaveLength(0);
  await confirm.getByRole("button", { name: "Install update" }).click();
  await expect(section.getByText("Applies on next connection")).toBeVisible();
  expect((await actions()).filter(x => x.action === "connect" || x.action === "disconnect")).toEqual([{ action: "connect", agent: "codex" }]);
  expect((await actions()).filter(x => /^usage/.test(x.action)).every(x => x.agent === "codex")).toBe(true);
  await page.evaluate(() => window.dispatchEvent(new Event("fixture-disconnect")));
  await expect(section.locator(".aiP-acp-usage")).toHaveCount(0);
  const usageCount = (await actions()).filter(x => /^usage/.test(x.action)).length;
  await section.getByRole("button", { name: "Check adapter versions" }).click();
  await expect(section.getByRole("button", { name: "Check adapter versions" })).toBeEnabled();
  expect((await actions()).filter(x => /^usage/.test(x.action))).toHaveLength(usageCount);
});
