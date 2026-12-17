/// <reference types="node" />
import { expect, test } from "@playwright/test";
import { installTauriFixture } from "./tauriFixture";
import { runNativeMenuCommand } from "./workspaceHelpers";
import parameters from "./deviceEditorParameters.json" with { type: "json" };

for (const theme of ["dark", "light"]) {
  test(`audio export remains scrollable at 360×280 ${theme}`, async ({ page }) => {
    await page.setViewportSize({ width: 360, height: 280 });
    await installTauriFixture(page);
    await page.goto("/");
    await page.getByRole("button", { name: /^Empty project/ }).click();
    await page.evaluate(theme => { document.documentElement.dataset.theme = theme; }, theme);
    await runNativeMenuCommand(page, "transport.export");
    const fields = page.locator(".export-audio-dialog .export-fields");
    await expect(fields).toBeVisible();
    await page.locator("#export-tail-seconds").scrollIntoViewIfNeeded();
    await expect(page.locator("#export-tail-seconds")).toBeInViewport();
    await expect(page.locator(".export-audio-dialog .btn-confirm")).toBeInViewport();
  });
  test(`audio export fits 1024×664 ${theme}`, async ({ page }) => {
    await page.setViewportSize({ width: 1024, height: 664 });
    await installTauriFixture(page);
    await page.addInitScript(theme => { localStorage.setItem("float-theme-preference", theme); }, theme);
    await page.goto("/");
    await page.getByRole("button", { name: /^Empty project/ }).click();
    await page.evaluate(theme => { document.documentElement.dataset.theme = theme; }, theme);
    await runNativeMenuCommand(page, "transport.export");
    const fields = page.locator(".export-audio-dialog .export-fields");
    await expect(fields).toBeVisible();
    const size = await fields.evaluate(el => ({ client: el.clientHeight, scroll: el.scrollHeight }));
    console.log(`export ${theme}: client=${size.client} scroll=${size.scroll}`);
    expect(size.scroll).toBeLessThanOrEqual(size.client + 1);
    await expect(page.locator("#export-range")).toBeVisible();
    await expect(page.locator("#export-is-stem")).toBeVisible();
    if (process.env.EXPO_SCREENSHOTS) await page.screenshot({ path: `${process.env.EXPO_SCREENSHOTS}/export-${theme}.png` });
  });
  test(`synth groups and shared settings at 360×280 ${theme}`, async ({ page }) => {
    await page.setViewportSize({ width: 360, height: 280 });
    await installTauriFixture(page);
    await page.addInitScript(({ params, theme }) => {
      localStorage.setItem("float-theme-preference", theme);
      const tauri = Reflect.get(window, "__TAURI_INTERNALS__");
      const original = tauri.invoke;
      tauri.invoke = (command: string, args: unknown) => {
        if (command === "get_plugin_editor_state") return Promise.resolve({ instance_id: "expo", plugin_id: { backend: "built_in", id: "float.synth" }, name: "Float Synth", enabled: true, revision: 1, sample_rate: 48000, parameters: params });
        if (command === "get_plugin_editor_meters") return Promise.resolve(null);
        if (command === "plugin_editor_setting") return Promise.resolve({ presets: [] });
        return original(command, args);
      };
    }, { params: parameters["float.synth"], theme });
    await page.goto("/?plugin-editor=expo");
    await page.evaluate(theme => { document.documentElement.dataset.theme = theme; }, theme);
    const host = page.getByTestId("builtin-device");
    await expect(page.locator(".device-frame-close")).toHaveCount(0);
    const row = host.locator(".device-synth > .device-controls-row");
    await expect(row).toBeVisible();
    const geometry = await row.evaluate(el => ({ direction: getComputedStyle(el).flexDirection, horizontal: el.scrollWidth - el.clientWidth, vertical: el.scrollHeight - el.clientHeight }));
    expect(geometry.direction).toBe("column");
    expect(geometry.horizontal).toBeLessThanOrEqual(1);
    expect(geometry.vertical).toBeGreaterThan(0);
    console.log(`synth ${theme}: ${JSON.stringify(geometry)}`);
    if (process.env.EXPO_SCREENSHOTS) await page.screenshot({ path: `${process.env.EXPO_SCREENSHOTS}/synth-${theme}.png` });
    await expect.poll(async () => row.evaluate(el => { el.scrollTop = el.scrollHeight; return el.scrollTop; })).toBeGreaterThan(0);
    await expect(row.locator(".device-knob-group").last()).toBeInViewport();
    await page.locator(".setting-name").click();
    await expect(page.locator(".setting-popup summary")).toBeInViewport();
    if (process.env.EXPO_SCREENSHOTS) await page.screenshot({ path: `${process.env.EXPO_SCREENSHOTS}/settings-${theme}.png` });
    await page.keyboard.press("Escape");
    await expect(page.locator(".setting-name")).toBeFocused();
  });
}