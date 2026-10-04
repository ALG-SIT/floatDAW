import { expect, test } from "@playwright/test";
import { installTauriFixture } from "./tauriFixture";

test.use({ launchOptions: { args: ["--use-angle=swiftshader", "--enable-unsafe-swiftshader"] } });

test("conversation keeps input stable through waiting, retry and navigation", async ({ page }) => {
  await installTauriFixture(page);
  await page.addInitScript(() => {
    const original = window.__TAURI_INTERNALS__!.invoke;
    let attempt = 0;
    window.__TAURI_INTERNALS__!.invoke = async (command, args) => {
      if (command === "get_app_settings") return { ...await original(command, args) as object, ai: { provider: "ollama", model: "fixture", cloud_consent: false, jev_enabled: false } };
      if (command === "chat_ai") {
        attempt++;
        await new Promise<void>(resolve => window.addEventListener("finish-test-reply", () => resolve(), { once: true }));
        if (attempt === 1) throw new Error("timeout");
        return { response: { text: "## Mix notes\n\n" + "Detailed explanation.\n\n".repeat(50) + "Final recommendation.", proposed_batch: null } };
      }
      return original(command, args);
    };
  });
  await page.goto("/");
  await page.getByRole("button", { name: /^Empty project/ }).click();
  await page.getByRole("button", { name: "AI Partner", exact: true }).click();
  const input = page.locator(".ai-chat-composer textarea");
  const y = async () => (await input.boundingBox())!.y;
  const initialY = await y();
  await input.fill("Explain the mix");
  await input.press("Enter");
  await expect(page.locator(".ai-magic-wait")).toBeVisible();
  await expect(page.locator(".ai-magic-wave span")).toHaveCount(7);
  await page.screenshot({ path: "../../artifacts/ux-partner/magic-wait.png" });
  expect(await y()).toBe(initialY);
  await page.getByRole("tab", { name: "History", exact: true }).click();
  await page.getByRole("tab", { name: "Partner", exact: true }).click();
  await expect(page.locator(".ai-magic-wait")).toBeVisible();
  await page.evaluate(() => window.dispatchEvent(new Event("finish-test-reply")));
  await expect(page.locator(".chat-messages-list [role=alert]")).toBeVisible();
  expect(await y()).toBe(initialY);
  await page.locator(".ai-error-container button").click();
  await expect(page.locator(".ai-magic-wait")).toBeVisible();
  await expect(page.locator(".role-user")).toHaveCount(1);
  await page.evaluate(() => window.dispatchEvent(new Event("finish-test-reply")));
  await expect(page.locator(".role-model")).toContainText("Final recommendation.");
  await expect(page.locator(".ai-magic-wait")).toHaveCount(0);
  expect(await y()).toBe(initialY);
  await expect(page.locator(".role-model h2")).toHaveText("Mix notes");
  const list = page.locator(".chat-messages-list");
  await list.evaluate(node => { node.scrollTop = 50; node.dispatchEvent(new Event("scroll", { bubbles: true })); });
  await page.getByRole("tab", { name: "History", exact: true }).click();
  await page.getByRole("tab", { name: "Partner", exact: true }).click();
  expect(await list.evaluate(node => node.scrollTop)).toBe(50);
  await page.screenshot({ path: "../../artifacts/ux-partner/reply.png" });
});

test("uses one prompt surface and keeps proposals in a separate result view", async ({ page }) => {
  await installTauriFixture(page);
  await page.addInitScript(() => {
    const original = window.__TAURI_INTERNALS__!.invoke;
    window.__TAURI_INTERNALS__!.invoke = async (command, args) => {
      if (command === "get_app_settings") return { ...await original(command, args) as object, ai: { provider: "ollama", model: "fixture", cloud_consent: false, jev_enabled: false } };
      if (command === "chat_ai") {
        return { response: { text: "I will prepare an editable proposal.", proposed_batch: null } };
      }
      return original(command, args);
    };
  });
  await page.goto("/");
  await page.getByRole("button", { name: /^Empty project/ }).click();
  await page.getByRole("button", { name: "AI Partner", exact: true }).click();

  await expect(page.getByRole("tab", { name: "Conversation" })).toHaveAttribute("aria-selected", "true");
  await expect(page.getByRole("radio")).toHaveCount(0);
  await page.locator(".ai-chat-composer textarea").fill("Make the chorus wider");
  const send = page.getByRole("button", { name: "Send" });
  await expect(send.locator("[data-icon=send]")).toBeVisible();
  const textareaBox = await page.locator(".ai-chat-composer textarea").boundingBox();
  const sendBox = await send.boundingBox();
  expect(textareaBox).not.toBeNull();
  expect(sendBox).not.toBeNull();
  expect(sendBox!.x).toBeGreaterThan(textareaBox!.x);
  expect(sendBox!.x + sendBox!.width).toBeLessThanOrEqual(textareaBox!.x + textareaBox!.width);
  expect(sendBox!.y + sendBox!.height).toBeLessThanOrEqual(textareaBox!.y + textareaBox!.height);
  await send.click();
  await page.getByRole("tab", { name: /Proposals/ }).click();
  await expect(page.getByText("MCP proposals appear here immediately.")).toBeVisible();
  await expect(page.locator(".ai-chat-composer")).toHaveCount(0);
});
