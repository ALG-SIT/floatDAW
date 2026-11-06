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
  await expect(panel.getByRole("checkbox")).toHaveCount(0);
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
  await expect(panel.getByRole("checkbox")).toHaveCount(0);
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

test("keeps the ACP composer compact when the slash command menu is open and supports Antigravity and OpenCode backends", async ({ page }, testInfo) => {
  await installTauriFixture(page, {
    appSettings: {
      ai: { provider: "ollama", endpoint: "http://127.0.0.1:11434", model: "qwen2.5-coder:14b", timeout_seconds: 120, cloud_consent: false },
    },
  });
  await page.addInitScript(() => {
    const internals = window.__TAURI_INTERNALS__!;
    const original = internals.invoke.bind(internals);
    let sentEvents = false;
    const configOptions = [
      { id: "model", category: "model", name: "Model", type: "select", currentValue: "gemini-3.8-flash", options: [{ value: "gemini-3.8-flash", name: "Gemini 3.8 Flash" }, { value: "gemini-4-argon", name: "Gemini 4 Argon" }] },
      { id: "thinking_level", category: "thought_level", name: "Thinking Level", type: "select", currentValue: "high", options: [{ value: "low", name: "Low" }, { value: "medium", name: "Medium" }, { value: "high", name: "High" }] },
    ];
    const availableCommands = [
      { name: "plan", description: "Plan carefully before executing a task (generates an implementation plan artifact and awaits user approval).", input: { hint: "<goal>" } },
      { name: "compact", description: "Compact and summarize conversation history to free context window space while preserving musical decisions." },
      { name: "usage", description: "Show model token usage and quota limits for the current session." },
      { name: "review-mix", description: "Analyze LUFS, true peak, stereo width, and frequency balance across all buses and stems in the current arrangement." },
      { name: "sound-selection", description: "Choose instruments, synth presets, drum kits, and audio loops that fit the genre, tempo, and arrangement role." },
      { name: "humanize", description: "Apply subtle timing and velocity variations to MIDI notes so phrases breathe naturally without losing groove." },
      { name: "logout", description: "Log out and clear stored credentials." },
    ];
    internals.invoke = async (command, args = {}) => {
      if (command === "get_app_settings") {
        const base = await original(command, args) as { ai: object };
        return { ...base, ai: { ...base.ai, provider: "ollama", endpoint: "http://127.0.0.1:11434", model: "qwen2.5-coder:14b" } };
      }
      if (command === "list_ai_models") return [{ id: "qwen2.5-coder:14b" }, { id: "llama3.3:70b" }];
      if (command === "chat_ai") {
        return {
          response: { text: "ドラムとベースの4小節パターンを作成しました。続けて調整したい箇所はありますか？", proposed_batch: null },
          route: { mode: "answer_only", project_summary: false, selection_detail: false, timeline_structure: false, plugin_catalog: false, action_catalog: false, command_schema: false, source: "llm", reason: "Fixture", confidence: null },
          proposal_status: "not_requested",
          validation_errors: [],
          plan_artifacts: [],
        };
      }
      if (command !== "acp_request") return original(command, args);
      const request = args.request as { action: string };
      if (request.action === "connect") {
        sentEvents = false;
        return { connection: "c-slash", session_id: "s-slash", initialize: { agentCapabilities: { loadSession: true, sessionCapabilities: { list: {}, resume: {} } } }, session: { configOptions } };
      }
      if (request.action === "poll") {
        if (!sentEvents) {
          sentEvents = true;
          return {
            connected: true,
            events: [
              { type: "update", update: { sessionUpdate: "user_message_chunk", messageId: "u1", content: { type: "text", text: "ドラムとベースを4小節作って" } } },
              { type: "update", update: { sessionUpdate: "agent_message_chunk", messageId: "a1", content: { type: "text", text: "ドラムとベースの4小節パターンを作成しました。続けて調整したい箇所はありますか？" } } },
              { type: "update", update: { sessionUpdate: "available_commands_update", availableCommands } },
            ],
          };
        }
        return { connected: true, events: [] };
      }
      return {};
    };
  });
  await page.goto("/");
  await page.getByRole("button", { name: /^Empty project/ }).click();
  await openContextPanel(page);
  const partnerSection = page.locator("#context-panel-partner");
  const builtinComposer = partnerSection.locator(".ai-chat-composer");
  const builtinInput = builtinComposer.locator("textarea");
  await builtinInput.fill("ドラムとベースを4小節作って");
  await builtinInput.press("Enter");
  await expect(partnerSection.locator(".role-model")).toContainText("ドラムとベースの4小節パターンを作成しました。");
  await partnerSection.screenshot({ path: testInfo.outputPath("builtin-partner-after.png") });

  await page.locator('[name="partner-backend"]').selectOption("antigravity");
  const panel = page.locator(".acp-panel:visible");
  await expect(panel.getByRole("heading", { name: "Connect Antigravity" })).toBeVisible();
  await page.locator('[name="partner-backend"]').selectOption("opencode");
  await expect(page.locator(".acp-panel:visible").getByRole("heading", { name: "Connect OpenCode" })).toBeVisible();
  await page.locator('[name="partner-backend"]').selectOption("antigravity");
  await expect(panel.getByRole("checkbox")).toHaveCount(0);
  await panel.getByRole("button", { name: "Connect Antigravity" }).click();
  const composer = panel.locator(".acp-composer");
  const input = composer.locator("textarea");
  await expect(panel.getByText("ドラムとベースの4小節パターンを作成しました。続けて調整したい箇所はありますか？")).toBeVisible();
  const beforeSlashBox = await composer.boundingBox();
  expect(beforeSlashBox!.height).toBeLessThan(150);
  await input.fill("/");
  const menu = panel.locator(".acp-command-menu");
  await expect(menu).toBeVisible();
  const afterSlashBox = await composer.boundingBox();
  const menuBox = await menu.boundingBox();
  const paneBox = await panel.boundingBox();
  expect(afterSlashBox!.height).toBeLessThan(150);
  expect(Math.abs(afterSlashBox!.height - beforeSlashBox!.height)).toBeLessThanOrEqual(4);
  expect(menuBox!.y).toBeGreaterThanOrEqual(paneBox!.y);
  expect(menuBox!.y + menuBox!.height).toBeLessThanOrEqual(afterSlashBox!.y);
  await partnerSection.screenshot({ path: testInfo.outputPath("acp-slash-after.png") });
});