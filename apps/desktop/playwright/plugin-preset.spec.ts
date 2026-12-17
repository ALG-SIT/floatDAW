import { expect, test } from "@playwright/test";
import { installTauriFixture } from "./tauriFixture";

for (const theme of ["light", "dark"]) test(`Preset branches follow sampler state and keyboard (${theme})`, async ({ page }) => {
  await page.setViewportSize({ width: 980, height: 600 });
  await installTauriFixture(page);
  await page.addInitScript(() => {
    const tauri = Reflect.get(window, "__TAURI_INTERNALS__");
    const original = tauri.invoke;
    let loaded = false;
    tauri.invoke = (command: string, args: unknown) => {
      if (command === "get_app_settings") return Promise.resolve({ general: { language: "ja" } });
      if (command === "plugin_editor_setting") return Promise.resolve({ presets: [
        { preset_id: "builtin:user", name: "Desk", values: { zone1_root_note: 60, zone1_low_note: 0, zone1_high_note: 127 } },
      ] });
      if (command === "load_factory_instrument") {
        loaded = !!args && typeof args === "object" && "instrumentId" in args && args.instrumentId === "nylon_guitar"
          && "instanceId" in args && args.instanceId === "sample";
        return Promise.resolve(null);
      }
      if (command === "get_plugin_editor_state") return Promise.resolve({
        instance_id: "sample", plugin_id: { backend: "built_in", id: "float.sampler" },
        name: "Float Sampler", enabled: true, revision: loaded ? 2 : 1, sample_rate: 48000,
        media_slots: (loaded ? ["Nylon Guitar E2", "Nylon Guitar E3", "Nylon Guitar E4"] : ["Clarinet D3", "Clarinet D4", "Clarinet D5"])
          .map((name, i) => ({ media_id: String(i), name })),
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
  await page.evaluate(theme => { document.documentElement.dataset.theme = theme; }, theme);
  const trigger = page.locator(".setting-name");
  await expect(trigger).toContainText("クラリネット");
  await trigger.click();
  const popup = page.locator(".setting-popup");
  const wood = popup.locator("summary", { hasText: "木管" });
  const submenu = popup.locator("details[open] .setting-branch");
  await wood.hover();
  await expect(submenu.locator('[aria-pressed="true"]')).toHaveText("クラリネット");
  await submenu.locator("button").hover();
  await expect(wood).toBeVisible();
  const parent = await popup.boundingBox();
  const child = await submenu.boundingBox();
  expect(parent?.width).toBe(232);
  expect(child?.x).toBe((parent?.x ?? 0) + 223);
  expect(child?.y).toBe(((await wood.boundingBox())?.y ?? 0) - 5);
  expect(child?.width).toBe(226);
  expect((await wood.boundingBox())?.height).toBe(28);
  console.log(theme, parent, child, await wood.boundingBox());
  if (process.env.PRESET_SHOTS) await page.screenshot({ path: `${process.env.PRESET_SHOTS}/${theme}.png` });
  await wood.focus();
  await page.keyboard.press("ArrowRight");
  await expect(submenu.locator("button")).toBeFocused();
  await page.keyboard.press("ArrowLeft");
  await expect(wood).toBeFocused();
  await page.keyboard.press("ArrowDown");
  await page.keyboard.press("ArrowRight");
  await expect(submenu.locator("button").first()).toBeFocused();
  await expect(submenu.locator("button").first()).toHaveText("ナイロンギター");
  await page.keyboard.press("Space");
  await expect(trigger).toContainText("ナイロンギター");
  await trigger.press("ArrowDown");
  await expect(popup.locator("button:enabled").first()).toBeFocused();
  await page.keyboard.press("End");
  await page.keyboard.press("Enter");
  await expect(submenu.getByText("Desk")).toBeFocused();
  await page.keyboard.press("Escape");
  await page.keyboard.press("Escape");
  await expect(trigger).toBeFocused();
  await page.setViewportSize({ width: 360, height: 280 });
  await trigger.click();
  await popup.locator("summary", { hasText: "弦楽器" }).hover();
  await expect(submenu).toBeInViewport({ ratio: 1 });
  await expect(submenu.locator('[aria-pressed="true"]')).toHaveText("ナイロンギター");
});
