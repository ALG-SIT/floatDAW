import { expect, test } from "@playwright/test";
import { installTauriFixture } from "./tauriFixture";
import { mkdir } from "node:fs/promises";
import path from "node:path";

// Real PluginEditorPage + BuiltinDeviceHost; only the Tauri boundary is simulated.
for (const width of [390, 1100]) {
  test(`preamp editor at ${width}px: readable stages, gestures and mode`, async ({ page }, testInfo) => {
    await page.setViewportSize({ width, height: 800 });
    await installTauriFixture(page);
    await page.addInitScript(() => {
      const tauri = (window as unknown as { __TAURI_INTERNALS__: { invoke: (command: string, args?: Record<string, unknown>) => Promise<unknown> } }).__TAURI_INTERNALS__;
      const original = tauri.invoke;
      let state = {
        instance_id: "preamp-fixture", name: "Preamp", plugin_id: { backend: "built_in", id: "float.preamp" }, enabled: true, revision: 1, sample_rate: 48000, media_slots: [],
        parameters: [
          { id: "mode", minimum: 0, maximum: 1, value: 0.5 },
          { id: "input_gain_db", minimum: -60, maximum: 24, value: 6 },
          { id: "drive_db", minimum: 0, maximum: 24, value: 9 },
          { id: "output_gain_db", minimum: -60, maximum: 24, value: -3 },
        ].map(p => ({ ...p, name: p.id, unit: p.id === "mode" ? "choice" : "dB", default_value: 0 })),
      };
      tauri.invoke = async (command, args = {}) => {
        if (command === "get_plugin_editor_state") return structuredClone(state);
        if (command === "get_plugin_editor_meters") return null;
        if (command === "preview_plugin_editor_parameter") return true;
        if (command === "set_plugin_editor_parameter") {
          state = { ...state, revision: state.revision + 1, parameters: state.parameters.map(p => p.id === args.paramId ? { ...p, value: args.value as number } : p) };
          return structuredClone(state);
        }
        return original(command, args);
      };
      localStorage.setItem("float-daw-language", "en");
    });
    await page.goto("/?plugin-editor=preamp-fixture");
    const device = page.locator(".device-preamp");
    await expect(device).toBeVisible();
    await expect(device.locator(".preamp-section")).toHaveCount(3);
    await expect(device.getByRole("meter")).toHaveCount(0);
    await expect(device.getByRole("radio", { name: "Analog", exact: true })).toHaveAttribute("aria-checked", "true");
    const drive = device.locator("[data-param='drive_db'] input.knob");
    await drive.focus(); await drive.press("ArrowUp");
    await expect(drive).toHaveValue("9.1");
    await device.getByRole("radio", { name: "Clean", exact: true }).click();
    await expect(device).toHaveAttribute("data-mode", "clean");
    await expect(drive).toHaveValue("9.1");
    // Each stage remains within the editor, with readable values rather than
    // overlapping or horizontal page scrolling at narrow widths.
    const geometry = await device.evaluate(element => ({
      overflow: document.documentElement.scrollWidth > window.innerWidth,
      boxes: [...element.querySelectorAll(".preamp-section")].map(section => {
        const r = section.getBoundingClientRect(); return { x: r.x, right: r.right, top: r.top, bottom: r.bottom };
      }),
    }));
    expect(geometry.overflow).toBe(false);
    for (const box of geometry.boxes) { expect(box.x).toBeGreaterThanOrEqual(0); expect(box.right).toBeLessThanOrEqual(width); }
    if (width === 390) expect(geometry.boxes[1].top).toBeGreaterThanOrEqual(geometry.boxes[0].bottom);
    else expect(geometry.boxes[1].x).toBeGreaterThanOrEqual(geometry.boxes[0].right);
    const directory = process.env.FLOAT_PREAMP_EVIDENCE ?? testInfo.outputDir;
    await mkdir(directory, { recursive: true });
    await page.screenshot({ path: path.join(directory, `preamp-${width}-clean.png`), fullPage: true });
    await device.getByRole("radio", { name: "Analog", exact: true }).click();
    await expect(device).toHaveAttribute("data-mode", "analog");
    await page.screenshot({ path: path.join(directory, `preamp-${width}-analog.png`), fullPage: true });
  });
}
