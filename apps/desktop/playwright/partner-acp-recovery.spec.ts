import { expect, test } from "@playwright/test";
import { installTauriFixture } from "./tauriFixture";
import { openContextPanel } from "./workspaceHelpers";

test.use({ viewport: { width: 1280, height: 900 }, launchOptions: { args: ["--use-angle=swiftshader", "--enable-unsafe-swiftshader"] } });

test("streams Codex text once across polls under React StrictMode", async ({ page }) => {
  await installTauriFixture(page);
  await page.addInitScript(() => {
    const internals = window.__TAURI_INTERNALS__!;
    const original = internals.invoke.bind(internals);
    let events: unknown[] = [];
    window.addEventListener("acp-stream", event => {
      events.push({ type: "update", update: { sessionUpdate: "agent_message_chunk", messageId: "codex-stream", content: { type: "text", text: (event as CustomEvent<string>).detail } } });
    });
    internals.invoke = async (command, args = {}) => {
      if (command !== "acp_request") return original(command, args);
      const request = args.request as { action: string };
      if (request.action === "connect") return { connection: "stream", session_id: "s", initialize: {}, session: {} };
      if (request.action === "poll") { const batch = events; events = []; return { connected: true, events: batch }; }
      return {};
    };
  });
  await page.goto("/");
  await page.getByRole("button", { name: /^Empty project/ }).click();
  await openContextPanel(page);
  await page.locator('[name="partner-backend"]').selectOption("codex");
  const panel = page.locator(".acp-panel:visible");
  await panel.getByRole("checkbox").check();
  await panel.getByRole("button", { name: "Connect Codex" }).click();
  let expected = "";
  for (const chunk of ["音源", "を", "確認", "します", "。"]) {
    expected += chunk;
    await page.evaluate(text => window.dispatchEvent(new CustomEvent("acp-stream", { detail: text })), chunk);
    await expect(panel.getByText(expected, { exact: true })).toBeVisible();
  }
});

test("keeps the ACP composer compact and resumes a conversation after a disconnected turn", async ({ page }, testInfo) => {
  await installTauriFixture(page);
  await page.addInitScript(() => {
    const internals = window.__TAURI_INTERNALS__!;
    const original = internals.invoke.bind(internals);
    let connected = true;
    let connects = 0;
    let prompts = 0;
    const configOptions = [
      { id: "model", category: "model", name: "Model", type: "select", currentValue: "sol", options: [{ value: "sol", name: "6.1 Sol" }] },
      ...["Mode", "Collaboration mode", "Reasoning effort", "Fast mode"].map(name => ({ id: name, name, type: "select", currentValue: "default", options: [{ value: "default", name: "Default" }] })),
    ];
    internals.invoke = async (command, args = {}) => {
      if (command !== "acp_request") return original(command, args);
      const request = args.request as { action: string };
      if (request.action === "connect") { connected = true; return { connection: `c${++connects}`, session_id: "song-session", initialize: { agentCapabilities: { sessionCapabilities: { resume: {} } } }, session: { configOptions } }; }
      if (request.action === "poll") return { connected, events: [] };
      if (request.action === "load_session") return { configOptions };
      if (request.action === "prompt") {
        if (++prompts === 1) {
          await new Promise<void>(resolve => window.addEventListener("disconnect-turn", () => resolve(), { once: true }));
          connected = false;
          throw new Error("Agent request timed out or disconnected");
        }
        return { stopReason: "end_turn" };
      }
      return {};
    };
  });
  await page.goto("/");
  await page.getByRole("button", { name: /^Empty project/ }).click();
  await openContextPanel(page);
  await page.locator('[name="partner-backend"]').selectOption("codex");
  const panel = page.locator(".acp-panel:visible");
  await panel.getByRole("checkbox").check();
  await panel.getByRole("button", { name: "Connect Codex" }).click();
  const composer = panel.locator(".acp-composer");
  const input = composer.locator("textarea");
  await expect(input).toBeEnabled();
  const box = await composer.boundingBox();
  expect(box!.height).toBeLessThan(150);
  await expect(panel.getByRole("combobox", { name: "Reasoning effort" })).toBeHidden();
  await panel.locator(".acp-config-menu > summary").click();
  await expect(panel.getByRole("combobox", { name: "Reasoning effort" })).toBeVisible();
  const popover = await panel.locator(".acp-config-popover").boundingBox();
  const paneBox = await panel.boundingBox();
  expect(popover!.x).toBeGreaterThanOrEqual(paneBox!.x);
  expect(popover!.y).toBeGreaterThanOrEqual(paneBox!.y);
  await panel.screenshot({ path: testInfo.outputPath("acp-settings.png") });
  await page.keyboard.press("Escape");
  await expect(panel.getByRole("combobox", { name: "Reasoning effort" })).toBeHidden();
  await input.fill("Long request\n".repeat(20));
  expect((await input.boundingBox())!.height).toBeLessThanOrEqual(132);
  await input.fill("First request");
  // Two rows at the inherited 14px font and 1.5 line-height, plus textarea padding.
  expect((await input.boundingBox())!.height).toBeLessThanOrEqual(48);
  await panel.getByRole("button", { name: "Send", exact: true }).click();
  await expect(panel.getByRole("button", { name: "Stop and disconnect" })).toBeVisible();
  await input.fill("Continue the mix");
  await page.evaluate(() => window.dispatchEvent(new Event("disconnect-turn")));
  await panel.getByRole("button", { name: "Reconnect", exact: true }).click();
  await expect(input).toHaveValue("Continue the mix");
  await expect(panel.getByText("First request", { exact: true })).toBeVisible();
  await panel.getByRole("button", { name: "Send", exact: true }).click();
  await input.fill("One more request");
  await expect(panel.getByRole("button", { name: "Send", exact: true })).toBeEnabled();
  await panel.screenshot({ path: testInfo.outputPath("acp-composer-recovered.png") });
  await composer.screenshot({ path: testInfo.outputPath("acp-composer-compact.png") });
});
