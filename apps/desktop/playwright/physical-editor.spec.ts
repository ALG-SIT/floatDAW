import { expect, test } from "@playwright/test";
import { installTauriFixture } from "./tauriFixture";
import parameters from "../src/components/devices/physicalParameters.fixture.json" with { type: "json" };
import { mkdir } from "node:fs/promises";
import path from "node:path";

// Real detached editor and controls; only Tauri IPC is mocked. Fixtures mirror DSP PARAMETERS.
for (const family of Object.keys(parameters) as (keyof typeof parameters)[]) {
  for (const { width, theme } of [{ width: 390, theme: "light" }, { width: 1280, theme: "light" }, { width: 390, theme: "dark" }, { width: 1280, theme: "dark" }]) {
    test(`${family} editor ${width}px ${theme}: localized controls, model, units and layout`, async ({ page }, testInfo) => {
      await page.setViewportSize({ width, height: 800 });
      await installTauriFixture(page);
      await page.addInitScript(({ family, parameters, theme }) => {
        localStorage.setItem("float-theme-preference", theme);
        const tauri = (window as unknown as { __TAURI_INTERNALS__: { invoke: (command: string, args?: Record<string, unknown>) => Promise<unknown> } }).__TAURI_INTERNALS__;
        const original = tauri.invoke;
        let state = { instance_id: "physical-fixture", name: "raw-name", plugin_id: { backend: "built_in", id: `float.${family}` }, enabled: true, revision: 1, sample_rate: 48000, media_slots: [], parameters };
        const edits: { paramId: unknown; value: unknown }[] = [];
        Object.assign(window, { physicalEdits: edits });
        tauri.invoke = async (command, args = {}) => {
          if (command === "get_app_settings") {
            const settings = await original(command, args) as { general: { language: string } };
            return { ...settings, general: { ...settings.general, language: "ja", theme } };
          }
          if (command === "get_plugin_editor_state") return structuredClone(state);
          if (command === "get_plugin_editor_meters") return null;
          if (command === "preview_plugin_editor_parameter") return true;
          if (command === "set_plugin_editor_parameter") {
            edits.push({ paramId: args.paramId, value: args.value });
            state = { ...state, revision: state.revision + 1, parameters: state.parameters.map(p => p.id === args.paramId ? { ...p, value: args.value as number } : p) };
            return structuredClone(state);
          }
          return original(command, args);
        };
      }, { family, parameters: parameters[family], theme });
      await page.goto("/?plugin-editor=physical-fixture");
      const device = page.getByTestId("builtin-device");
      await expect(device).toBeVisible();
      await expect(page.locator(".settings-bar")).toHaveAccessibleName(/^Float /);
      await expect(device.locator(".physical-caption")).toHaveText("モデル");
      await expect(device.locator(".physical-insight")).toBeVisible();
      await expect(device.getByRole("meter")).toHaveCount(1);
      for (const p of parameters[family]) await expect(device.locator(`[data-param='${p.id}']`)).toBeVisible();
      const knob = device.locator(`[data-param='${parameters[family][1].id}'] input.knob`);
      await knob.focus();
      await knob.press("ArrowUp");
      await expect.poll(() => page.evaluate(() => (window as unknown as { physicalEdits: unknown[] }).physicalEdits.length)).toBe(1);
      await device.getByRole("radio").nth(1).click();
      await expect(device.getByRole("radio").nth(1)).toHaveAttribute("aria-checked", "true");
      await expect.poll(() => page.evaluate(() => (window as unknown as { physicalEdits: unknown[] }).physicalEdits.length)).toBe(2);
      const geometry = await device.evaluate(element => ({
        overflow: document.documentElement.scrollWidth > innerWidth,
        belowViewport: innerWidth >= 1280 && [...element.querySelectorAll(".physical-control")].some(e => e.getBoundingClientRect().bottom > innerHeight),
        clipped: [...element.querySelectorAll(".physical-group, .device-knob-label, .physical-model button")].filter(e => {
          const r = e.getBoundingClientRect(); return (innerWidth >= 780 && (r.left < 0 || r.right > innerWidth)) || e.scrollWidth > e.clientWidth + 1 || e.scrollHeight > e.clientHeight + 1;
        }).map(e => e.textContent),
      }));
      expect(geometry).toEqual({ overflow: false, belowViewport: false, clipped: [] });
      const directory = process.env.FLOAT_PHYSICAL_EVIDENCE ?? testInfo.outputDir;
      await mkdir(directory, { recursive: true });
      await page.screenshot({ path: path.join(directory, `${family}-${width}-${theme}-ja.png`), fullPage: true });
      if (width === 390) {
        await device.locator(".physical-group").last().scrollIntoViewIfNeeded();
        await page.screenshot({ path: path.join(directory, `${family}-${width}-${theme}-ja-output.png`), fullPage: true });
      }
    });
  }
}
