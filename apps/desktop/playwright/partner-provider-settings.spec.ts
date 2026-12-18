import { expect, test } from "@playwright/test";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { installTauriFixture } from "./tauriFixture";
import { openContextPanel } from "./workspaceHelpers";
import type { AppSettings, DesktopState } from "../src/types";

test.use({ viewport: { width: 1440, height: 900 }, launchOptions: { args: ["--use-angle=swiftshader", "--enable-unsafe-swiftshader"] } });

for (const theme of ["light", "dark"] as const) test(`registers named compatible services and selects one per conversation (${theme})`, async ({ page }) => {
  const capture = process.env.FLOAT_AI_EVIDENCE;
  const jazz = process.env.FLOAT_AI_JAZZ_FIXTURE;
  await installTauriFixture(page, jazz ? JSON.parse(readFileSync(jazz, "utf8")) as DesktopState : {});
  await page.addInitScript(theme => {
    const internals = window.__TAURI_INTERNALS__!;
    const original = internals.invoke.bind(internals);
    let saved: AppSettings | undefined;
    let probes = 0;
    internals.invoke = async (method, args = {}) => {
      if (method === "get_app_settings") {
        const settings = saved ?? await original<AppSettings>(method, args);
        return { ...settings, general: { ...settings.general, theme } };
      }
      if (method === "set_app_settings") { saved = args.settings as AppSettings; return; }
      if (method === "chatgpt_plan_status") return { signedIn: false, planAllowed: false, email: null };
      if (method === "ai_secret_source" || method === "jev_secret_source") return "missing";
      if (method === "list_ai_models") {
        if (typeof args.provider === "object" && args.provider !== null) {
          const anth = "anthropic_compatible" in args.provider;
          if (args.testSecret) probes++;
          return [{ id: anth ? "fixture-messages" : "fixture-completions" }];
        }
        throw new Error("offline fixture service");
      }
      if (method === "save_ai_secret") return;
      if (method === "test_provider_probes") return probes;
      if (method === "chat_ai") {
        document.documentElement.dataset.provider = JSON.stringify(args.provider);
        return { response: { text: "Fixture reply", proposed_batch: null }, route: { source: "llm", mode: "answer_only" }, validation_errors: [], plan_artifacts: [] };
      }
      return original(method, args);
    };
  }, theme);
  const shot = (name: string) => capture && page.screenshot({ path: join(capture, `${name}-${theme}.png`) });
  await page.goto("/");
  if (!jazz) await page.getByRole("button", { name: /^Empty project/ }).click();
  const pane = await openContextPanel(page);
  await expect(pane.getByText("Connect an AI partner", { exact: true })).toBeVisible();
  await shot("first");
  await pane.getByRole("button", { name: /Add compatible endpoint/ }).click();
  const settings = page.getByRole("dialog", { name: "Settings", exact: true });
  const form = settings.getByRole("dialog", { name: "Add compatible endpoint…" });
  const register = async (name: string, anth: boolean) => {
    if (anth) await form.getByRole("button", { name: "Anthropic compatible" }).click();
    await form.getByRole("textbox", { name: "Name", exact: true }).fill(name);
    await form.getByRole("textbox", { name: /Base URL/ }).fill(anth ? "http://192.168.1.21:8001/v1" : "http://192.168.1.20:8000/v1");
    await form.getByLabel("API key (optional)").fill("fixture-key");
    const add = form.getByRole("button", { name: "Add", exact: true });
    await expect(add).toBeEnabled(); // 接続テストは任意（成功は必須ではない）
    await form.getByRole("button", { name: "Test connection" }).click();
    await expect(add).toBeEnabled();
    if (anth) await shot("compatible");
    await add.click();
    await expect(form).toBeHidden();
    await expect(settings.getByText(name, { exact: true })).toBeVisible();
  };
  await register("Home server", false);
  await settings.getByRole("button", { name: /Add compatible endpoint/ }).click();
  await register("Studio gateway", true);
  expect(await page.evaluate(() => window.__TAURI_INTERNALS__!.invoke("test_provider_probes"))).toBe(2);
  const rows = await settings.locator(".aiP-settings .aiP-sr").evaluateAll(nodes => nodes.slice(0, 6).map(node => ({ width: node.getBoundingClientRect().width, height: node.getBoundingClientRect().height, leading: node.querySelector(".aiP-tx")?.getBoundingClientRect().left })));
  expect(rows.length).toBe(6);
  expect(new Set(rows.map(row => row.leading)).size).toBe(1);
  expect(rows.every(row => row.height >= 48)).toBe(true);
  if (capture) console.log(JSON.stringify({ theme, rows }));
  await shot("settings");
  await settings.locator(".close-button").click();
  await expect(settings).toBeHidden();
  await expect(pane.getByRole("button", { name: /Home server/ })).toBeVisible();
  await expect(pane.getByRole("button", { name: /Studio gateway/ })).toBeVisible();
  await expect(pane.locator(".aiP-services")).not.toContainText("fixture-");
  await shot("new");
  await pane.getByRole("button", { name: /Studio gateway/ }).click();
  const composer = pane.locator(".ai-chat-composer");
  await composer.locator("textarea").fill("Check the chorus");
  await composer.getByRole("button", { name: "Send" }).click();
  await expect(pane.getByText("Fixture reply")).toBeVisible();
  await expect(page.locator("html")).toHaveAttribute("data-provider", /anthropic_compatible/);
  await composer.getByRole("button", { name: "Switch model" }).click();
  await expect(composer.getByRole("button", { name: /fixture-messages/ })).toBeVisible();
  await expect(composer.getByRole("button", { name: /Home server/ })).toHaveCount(0);
  await shot("conversation");
});

for (const service of ["OpenAI", "ChatGPT"] as const) test(`refreshes the open chooser when ${service} credentials change`, async ({ page }) => {
  await installTauriFixture(page);
  await page.addInitScript(() => {
    const ipc = window.__TAURI_INTERNALS__!;
    const original = ipc.invoke.bind(ipc);
    let key = false;
    let signedIn = false;
    const plan = () => ({ signedIn, planAllowed: signedIn, email: null, welcomeShown: true });
    ipc.invoke = async (command, args = {}) => {
      if (command === "ai_secret_source") return args.provider === "open_ai" && key ? "keychain" : "missing";
      if (command === "save_ai_secret") { key = true; return; }
      if (command === "delete_ai_secret") { key = false; return; }
      if (command === "chatgpt_plan_status") return plan();
      if (command === "chatgpt_plan_sign_in") { signedIn = true; return plan(); }
      if (command === "chatgpt_plan_sign_out") { signedIn = false; return { remoteRevocationConfirmed: true }; }
      if (command === "list_ai_models") return [];
      return original(command, args);
    };
  });
  await page.goto("/");
  await page.getByRole("button", { name: /^Empty project/ }).click();
  const pane = await openContextPanel(page);
  await expect(pane.getByText("Connect an AI partner", { exact: true })).toBeVisible();
  await pane.getByRole("button", { name: service === "OpenAI" ? /OpenAI · Anthropic · Gemini/ : /ChatGPT/ }).click();
  const settings = page.getByRole("dialog", { name: "Settings", exact: true });
  const row = settings.locator(".aiP-entry").filter({ has: page.getByText(service, { exact: true }) });
  if (service === "OpenAI") {
    await row.getByLabel("OpenAI API key").fill("fixture-only");
    await row.getByRole("button", { name: "Register credential" }).click();
  } else await row.getByRole("button", { name: "Continue with ChatGPT" }).click();
  await expect(row.getByText("Connected", { exact: true })).toBeVisible();
  const card = pane.locator(".aiP-services").getByText(service, { exact: true });
  await expect(card).toBeVisible({ timeout: 3000 });
  if (service === "OpenAI") {
    await row.getByRole("button", { name: "Change", exact: true }).click();
    await row.getByRole("button", { name: "Delete credential" }).click();
  } else await row.getByRole("button", { name: "Sign out" }).click();
  await expect(card).toHaveCount(0);
  await settings.locator(".close-button").click();
  await expect(pane.getByText("Connect an AI partner", { exact: true })).toBeVisible();
});
