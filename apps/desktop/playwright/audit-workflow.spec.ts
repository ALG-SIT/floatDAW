import { expect, test, type Locator, type Page } from "@playwright/test";
import { installTauriFixture } from "./tauriFixture";
import { runNativeMenuCommand } from "./workspaceHelpers";

// Real React in Chromium, deterministic mocked Tauri IPC; not a backend/audio test.
test.use({ launchOptions: { args: ["--use-angle=swiftshader", "--enable-unsafe-swiftshader"] } });
const evidence = process.env.FLOAT_AUDIT_SCREENSHOTS;
async function screenshot(page: Page, name: string) {
  if (evidence) await page.screenshot({ path: `${evidence}/${name}.png` });
}
async function inViewport(locator: Locator) {
  await expect(locator).toBeVisible();
  const box = await locator.boundingBox();
  const viewport = locator.page().viewportSize();
  expect(box).not.toBeNull();
  expect(viewport).not.toBeNull();
  expect(box!.x).toBeGreaterThanOrEqual(0);
  expect(box!.y).toBeGreaterThanOrEqual(0);
  expect(box!.x + box!.width).toBeLessThanOrEqual(viewport!.width);
  expect(box!.y + box!.height).toBeLessThanOrEqual(viewport!.height);
}

for (const order of ["keydown-first", "compositionend-first"] as const) {
  test(`palette protects IME Enter (${order}) then resumes ordinary Enter`, async ({ page }) => {
    await installTauriFixture(page);
    await page.goto("/");
    await page.getByRole("button", { name: /^Empty project/ }).click();
    const opener = page.getByRole("button", { name: "Commands", exact: true });
    await opener.click();
    const palette = page.getByTestId("command-palette");
    const search = palette.getByRole("combobox");
    await search.fill("Add audio track");
    await expect(palette.getByRole("option")).toHaveCount(1);
    await search.evaluate((input, order) => {
      input.dispatchEvent(new CompositionEvent("compositionstart", { bubbles: true }));
      if (order === "compositionend-first") input.dispatchEvent(new CompositionEvent("compositionend", { bubbles: true, data: "音声" }));
      input.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", keyCode: order === "keydown-first" ? 229 : 13, isComposing: order === "keydown-first", bubbles: true }));
      if (order === "keydown-first") input.dispatchEvent(new CompositionEvent("compositionend", { bubbles: true, data: "音声" }));
      input.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", repeat: true, bubbles: true }));
      input.dispatchEvent(new KeyboardEvent("keyup", { key: "Enter", bubbles: true }));
    }, order);
    await expect(palette).toBeVisible();
    await expect(page.locator(".track-header")).toHaveCount(0);
    await screenshot(page, `ime-enter-${order}`);
    await search.press("Enter");
    await expect(palette).toBeHidden();
    await expect(page.locator(".track-header")).toHaveCount(1);
    await expect(opener).toBeFocused();
  });
}

test("palette candidate navigation must still protect Safari compositionend-first confirmation Enter", async ({ page }) => {
  await installTauriFixture(page);
  await page.goto("/");
  await page.getByRole("button", { name: /^Empty project/ }).click();
  await page.getByRole("button", { name: "Commands", exact: true }).click();
  const palette = page.getByTestId("command-palette");
  const search = palette.getByRole("combobox");
  await search.fill("Add audio track");
  await expect(palette.getByRole("option")).toHaveCount(1);
  await search.evaluate(input => {
    input.dispatchEvent(new CompositionEvent("compositionstart", { bubbles: true }));
    input.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowDown", keyCode: 229, isComposing: true, bubbles: true }));
    input.dispatchEvent(new KeyboardEvent("keyup", { key: "ArrowDown", bubbles: true }));
    // Safari can report compositionend before the confirming Enter keydown.
    input.dispatchEvent(new CompositionEvent("compositionend", { bubbles: true, data: "音声" }));
    input.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", keyCode: 13, isComposing: false, bubbles: true }));
    input.dispatchEvent(new KeyboardEvent("keyup", { key: "Enter", bubbles: true }));
  });
  await screenshot(page, "ime-candidate-navigation-safari-confirmation");
  // Soft assertions preserve independent evidence of both leaked action and closure.
  await expect.soft(palette).toBeVisible();
  await expect.soft(page.locator(".track-header")).toHaveCount(0);
});

test("palette protects composing Escape and recovers ordinary Escape and Enter", async ({ page }) => {
  await installTauriFixture(page);
  await page.goto("/");
  await page.getByRole("button", { name: /^Empty project/ }).click();
  const opener = page.getByRole("button", { name: "Commands", exact: true });
  await opener.click();
  const palette = page.getByTestId("command-palette");
  const search = palette.getByRole("combobox");
  await search.fill("Add audio track");
  await search.dispatchEvent("compositionstart");
  // Safari-style keydown may omit isComposing: composition lifecycle still owns it.
  await search.press("Escape");
  await expect(palette).toBeVisible();
  await expect(search).toBeFocused();
  await search.dispatchEvent("compositionend", { data: "" });
  await search.press("Escape");
  await expect(palette).toBeHidden();
  await expect(opener).toBeFocused();
  await opener.click();
  await search.fill("Add audio track");
  await search.press("Enter");
  await expect(page.locator(".track-header")).toHaveCount(1);
});

test("tempo restores authoritative BPM after immediate and delayed rejection, then resumes editing", async ({ page }) => {
  await installTauriFixture(page);
  await page.addInitScript(() => {
    const ipc = window.__TAURI_INTERNALS__!;
    const original = ipc.invoke;
    let count = 0;
    ipc.invoke = async (command, args) => {
      if (command === "apply_batch") {
        count++;
        document.body.dataset.tempoAttempts = String(count);
        if (count === 2) await new Promise<void>(resolve => window.addEventListener("audit-release-tempo", () => resolve(), { once: true }));
        throw new Error("Audit tempo rejection");
      }
      return original(command, args);
    };
  });
  await page.goto("/");
  await page.getByRole("button", { name: /^Empty project/ }).click();
  const tempo = page.getByRole("textbox", { name: "BPM", exact: true });
  await tempo.dblclick();
  await tempo.fill("130");
  await tempo.press("Enter");
  await expect(tempo).toHaveValue("120");
  await expect(page.locator(".session-notices [role=alert]")).toContainText("Audit tempo rejection");
  await tempo.dblclick();
  await tempo.fill("140");
  await tempo.press("Enter");
  await expect(page.locator("body")).toHaveAttribute("data-tempo-attempts", "2");
  // App-level busy state intentionally prevents another edit while IPC is pending.
  await expect(tempo).toBeDisabled();
  await screenshot(page, "tempo-pending-rejection");
  await page.evaluate(() => window.dispatchEvent(new Event("audit-release-tempo")));
  await expect(tempo).toBeEnabled();
  await expect(tempo).toHaveValue("120");
  await expect(page.locator(".session-notices [role=alert]")).toContainText("Audit tempo rejection");
  await screenshot(page, "tempo-rejected");
  await tempo.dblclick();
  await tempo.fill("155");
  await expect(tempo).toHaveValue("155");
  await tempo.press("Escape");
  await expect(tempo).toHaveValue("120");
  await expect(page.locator("body")).toHaveAttribute("data-tempo-attempts", "2");
});

for (const language of ["en", "ja"] as const) {
  for (const viewport of [{ width: 1280, height: 800 }, { width: 1920, height: 1200 }, { width: 800, height: 600 }, { width: 640, height: 480 }]) {
    test(`export preflight and corrected submission ${language} ${viewport.width}x${viewport.height}`, async ({ page }, testInfo) => {
      await page.setViewportSize(viewport);
      await installTauriFixture(page);
      await page.addInitScript((language) => {
        const ipc = window.__TAURI_INTERNALS__!;
        const original = ipc.invoke;
        ipc.invoke = async (command, args) => {
          if (command === "get_app_settings") {
            const settings = await original(command, args) as { general: { language: string } };
            settings.general.language = language;
            return settings;
          }
          if (command === "plugin:dialog|save") return "/tmp/audit-fixture-only.wav";
          if (command === "export_audio") {
            document.body.dataset.auditExport = JSON.stringify(args);
            // Keep pending: verifies submission and visible progress, not file rendering.
            return new Promise(() => {});
          }
          return original(command, args);
        };
      }, language);
      await page.goto("/");
      await page.getByRole("button", { name: language === "en" ? /^Empty project/ : /^空のプロジェクト/ }).click();
      await runNativeMenuCommand(page, "transport.export");
      const dialog = page.locator(".export-audio-dialog");
      const start = dialog.locator(".btn-confirm");
      const path = page.locator("#export-output-path");
      const tail = page.locator("#export-tail-seconds");
      const issues = page.locator("#export-preflight");
      await expect(path).toHaveJSProperty("readOnly", true);
      await tail.fill("-1");
      await page.locator("#export-range").selectOption("loop");
      await expect(issues.getByRole("listitem")).toHaveCount(3);
      await expect(issues).toContainText(language === "en" ? "output" : "出力先");
      await expect(start).toBeDisabled();
      await expect(start).toHaveAttribute("aria-describedby", "export-preflight");
      await inViewport(start);
      await inViewport(issues);
      expect(await issues.evaluate(node => node.scrollWidth <= node.clientWidth)).toBe(true);
      await expect(page.locator("body")).not.toHaveAttribute("data-audit-export");
      const label = `${language}-${viewport.width}x${viewport.height}`;
      await screenshot(page, `export-invalid-${label}`);
      const feedback = dialog.locator(".export-feedback-slot");
      const visibility = await feedback.evaluate(node => ({ clientHeight: node.clientHeight, scrollHeight: node.scrollHeight, overflowY: getComputedStyle(node).overflowY }));
      await testInfo.attach(`feedback-${label}`, { body: JSON.stringify(visibility), contentType: "application/json" });
      // All three messages must fit without scrolling the fixed feedback slot.
      expect(visibility.scrollHeight).toBeLessThanOrEqual(visibility.clientHeight);
      expect(await feedback.evaluate(node => node.scrollTop)).toBe(0);
      for (const item of await issues.getByRole("listitem").all()) {
        expect(await item.evaluate(node => {
          const slot = node.closest(".export-feedback-slot")!.getBoundingClientRect();
          const item = node.getBoundingClientRect();
          return item.top >= slot.top && item.bottom <= slot.bottom;
        })).toBe(true);
        await inViewport(item);
      }
      const invalidButtonBox = await start.boundingBox();
      await inViewport(start);
      await screenshot(page, `export-invalid-last-message-${label}`);
      await dialog.locator(".path-row button").click();
      await expect(path).toHaveValue("/tmp/audit-fixture-only.wav");
      await expect(start).toBeDisabled();
      for (const invalidTail of ["", "121"]) {
        await tail.fill(invalidTail);
        await expect(start).toBeDisabled();
      }
      await tail.fill("0.5");
      await expect(start).toBeDisabled();
      await page.locator("#export-range").selectOption("all");
      await expect(issues).toHaveCount(0);
      await expect(start).toBeEnabled();
      await inViewport(start);
      expect(await start.boundingBox()).toEqual(invalidButtonBox);
      const fields = dialog.locator(".export-fields");
      const layout = await fields.evaluate(node => ({ clientHeight: node.clientHeight, scrollHeight: node.scrollHeight, overflowY: getComputedStyle(node).overflowY }));
      expect(layout.overflowY).toBe("auto");
      if (viewport.height <= 600) {
        expect(layout.scrollHeight).toBeGreaterThan(layout.clientHeight);
        await path.focus();
        await inViewport(path);
        await tail.focus();
        await inViewport(tail);
        await inViewport(start);
      }
      await testInfo.attach(`fields-${label}`, { body: JSON.stringify(layout), contentType: "application/json" });
      await screenshot(page, `export-corrected-${label}`);
      await start.click();
      await expect.poll(() => page.locator("body").getAttribute("data-audit-export")).toContain('"output_path":"/tmp/audit-fixture-only.wav"');
      const payload = JSON.parse((await page.locator("body").getAttribute("data-audit-export"))!);
      expect(payload.config).toMatchObject({ tail_seconds: 0.5, range_kind: "all" });
      await expect(dialog.getByRole("progressbar")).toBeVisible();
      await expect(start).toBeDisabled();
      await inViewport(start);
      await screenshot(page, `export-submitted-${label}`);
    });
  }
}
