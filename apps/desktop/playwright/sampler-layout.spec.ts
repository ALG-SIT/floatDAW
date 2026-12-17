import { expect, test } from "@playwright/test";
import { installTauriFixture } from "./tauriFixture";

test("Sampler keeps its range and keys usable when the controls wrap", async ({ page }) => {
  await page.setViewportSize({ width: 780, height: 600 });
  await installTauriFixture(page);
  await page.addInitScript(() => {
    const tauri = Reflect.get(window, "__TAURI_INTERNALS__");
    const original = tauri.invoke;
    tauri.invoke = (command: string, args: unknown) => {
      if (command === "get_plugin_editor_state") return Promise.resolve({
        instance_id: "sample", plugin_id: { backend: "built_in", id: "float.sampler" },
        name: "Float Sampler", enabled: true, revision: 1, sample_rate: 48000,
        parameters: ["root", "low", "high"].map((key, i) => ({
          id: `zone1_${key}_note`, name: key, minimum: 0, maximum: 127,
          unit: "", default_value: [60, 0, 127][i], value: [60, 0, 127][i],
        })),
      });
      if (command === "get_plugin_editor_meters") return Promise.resolve(null);
      return original(command, args);
    };
  });
  await page.goto("/?plugin-editor=sample");
  const keyboard = page.getByTestId("sampler-keyboard");
  await expect(keyboard.locator("[data-key]")).toHaveCount(48);
  await expect(page.locator(".settings-bar")).toHaveCSS("height", "80px");
  await expect(page.locator(".device-frame-power")).toHaveCSS("width", "30px");
  await expect(page.locator(".setting-name")).toHaveCSS("width", "280px");
  await expect(page.locator(".setting-name")).toHaveCSS("height", "31px");
  await expect(keyboard).toHaveCSS("height", "108px");
  await expect(page.locator(".sampler-zones")).toHaveCSS("height", "55px");
  await page.locator(".sampler-octave").first().click();
  await expect(keyboard.locator('[data-key="36"]')).toBeVisible();
  await expect(keyboard.locator('[data-key="84"]')).toHaveCount(0);
  for (const [width, height] of [[780, 600], [640, 440], [360, 280]]) {
    await page.setViewportSize({ width, height });
    await expect(keyboard.locator('[data-key="60"]')).toBeInViewport();
    await expect(page.locator(".sampler-root-mode")).toBeEnabled();
    expect.soft((await keyboard.boundingBox())?.height).toBeGreaterThanOrEqual(80);
    expect.soft((await page.getByTestId("sampler-range").boundingBox())?.height).toBeGreaterThanOrEqual(24);
  }
});
