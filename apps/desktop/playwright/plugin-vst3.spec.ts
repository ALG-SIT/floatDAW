import { expect, test } from "@playwright/test";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { installTauriFixture } from "./tauriFixture";

// Exercise the actual offline document shipped in the editor child. This test
// substitutes only the IPC peer, not a picture or imitation of a vendor UI.
const strip = readFileSync(resolve(process.cwd(), "../../crates/float-plugin-sandbox/src/native_editor/settings.html"), "utf8");
const output = process.env.VST_SHOTS;
for (const theme of ["light", "dark"]) {
  test(`VST3 child settings: bounded intents and acknowledged state (${theme})`, async ({ page }) => {
    await page.setViewportSize({ width: 780, height: 80 });
    const messages: string[] = [];
    await page.exposeFunction("recordIPC", (message: string) => messages.push(message));
    await page.evaluate(() => {
      Reflect.set(window, "ipc", { postMessage: Reflect.get(window, "recordIPC") });
    });
    await page.setContent(strip);
    await expect.poll(() => messages.at(-1)).toBe("ready");
    const projection = {
      ticket: "c201216f-8ecd-44fe-b06e-7df7c672544f", japanese: true, dark: theme === "dark", enabled: true,
      previous: false, more: true, recall: true, selected: null, error: false,
      rows: [{ name: "Warm Pad", bank: "Keys" }, { name: "<img src=x>", bank: null }],
    };
    const project = (values: Partial<typeof projection>, reset = false) => page.evaluate(([data, fresh]) => {
      Reflect.get(window, "projectSettings")(data, fresh);
    }, [{ ...projection, ...values }, reset]);
    const expectIntent = async (action: object) => {
      await expect.poll(() => messages.at(-1)).toBe(JSON.stringify({ ticket: projection.ticket, action }));
    };
    await project({ rows: [], more: false }, true);
    await expect(page.locator("#prev")).toBeDisabled();
    await expect(page.locator("#next")).toBeDisabled();
    await expect.poll(() => messages.at(-1)).toBe("painted");
    const header = page.locator("header");
    const power = page.locator("#power");
    const settings = page.locator("#settings");
    const geometry = await Promise.all([header.boundingBox(), power.boundingBox(), settings.boundingBox()]);
    console.log("VST3 strip", theme, geometry);
    expect(geometry[0]).toEqual({ x: 0, y: 0, width: 780, height: 80 });
    expect(geometry[1]).toEqual({ x: 14, y: 24.5, width: 30, height: 30 });
    expect(geometry[2]).toEqual({ x: 54, y: 9, width: 280, height: 31 });
    await expect(header).not.toContainText("専用画面");
    await expect(power).toHaveAttribute("aria-pressed", "true");
    if (output) await header.screenshot({ path: `${output}/bar-${theme}.png` });
    await power.click();
    await expectIntent({ kind: "power" });
    await expect(power).toHaveAttribute("aria-pressed", "true");
    await power.click();
    await project({ enabled: false });
    await expect(power).toHaveAttribute("aria-pressed", "false");
    expect(messages.filter(message => message.includes('"kind":"power"'))).toHaveLength(1);
    await settings.click();
    await expectIntent({ kind: "list", direction: 0 });
    expect(messages).toContain("expand");
    await page.setViewportSize({ width: 780, height: 440 });
    await project({});
    await expect(page.locator("#choices img")).toHaveCount(0);
    await expect(page.locator("#choices")).toContainText("<img src=x>");
    await project({ rows: [projection.rows[0], { name: "Desk", bank: null }] });
    await expect(header).toHaveCount(1);
    await expect(page.locator("#panel")).toHaveCSS("height", "360px");
    // Wait for the resized child viewport to replace its previous 80px backing store.
    if (output) {
      await page.evaluate(() => new Promise<void>(done => requestAnimationFrame(() => requestAnimationFrame(() => done()))));
      await page.screenshot({ path: `${output}/menu-${theme}.png` });
    }
    await page.locator("#choices button").first().click();
    await expectIntent({ kind: "load", index: 0 });
    await expect(page.locator("#panel")).toBeHidden();
    await project({});
    await page.locator("#next").click();
    await expectIntent({ kind: "step", forward: true });
    await project({});
    await settings.press("ArrowDown");
    await expectIntent({ kind: "list", direction: 0 });
    await project({});
    await expect(page.locator("#saveAs")).toBeFocused();
    await page.keyboard.press("End");
    await expect(page.locator("#more")).toBeFocused();
    await page.locator("#setDefault").click();
    await page.locator("#sound").fill("Desk 1");
    await page.locator("#save").click();
    await expectIntent({ kind: "save", name: "Desk 1", make_default: true });
    await project({ error: true });
    await expect(page.getByRole("alert")).toBeVisible();
    await page.getByRole("alert").click();
    await settings.click();
    await project({});
    await page.keyboard.press("Escape");
    await expect.poll(() => messages.at(-1)).toBe("collapse");
    await expect(settings).toBeFocused();
    await page.setViewportSize({ width: 280, height: 80 });
    expect(await page.evaluate(() => document.body.scrollWidth)).toBe(280);
  });

  test(`VST3 no-view fallback keeps power and settings, not a second launch (${theme})`, async ({ page }) => {
    await page.setViewportSize({ width: 780, height: 500 });
    await installTauriFixture(page);
    await page.addInitScript(() => {
      const tauri = Reflect.get(window, "__TAURI_INTERNALS__");
      const invoke = tauri.invoke;
      const state = {
        instance_id: "vst", name: "VST3", plugin_id: { backend: "vst3", id: "fixture" },
        sample_rate: 48000, media_slots: [], revision: 1, enabled: true,
        parameters: [{ id: "vst3:1", name: "Mix", default_value: 0.5, value: 0.5, minimum: 0, maximum: 1, unit: "normalized" }],
      };
      tauri.invoke = (command: string, args: unknown) => {
        if (command === "get_app_settings") return Promise.resolve({ general: { language: "ja" } });
        if (command === "get_plugin_editor_state") return Promise.resolve(state);
        if (command === "get_plugin_editor_meters") return Promise.resolve(null);
        if (command === "plugin_editor_setting") return Promise.resolve({ presets: [{ preset_id: "one", name: "Desk", source: "library" }] });
        if (command === "set_plugin_editor_enabled") {
          state.enabled = false;
          state.revision++;
          return Promise.resolve(state);
        }
        return invoke(command, args);
      };
    });
    await page.goto("/?plugin-editor=vst");
    const bar = page.locator(".settings-bar");
    await expect(bar).toBeVisible();
    await page.evaluate(theme => { document.documentElement.dataset.theme = theme; }, theme);
    await expect(page.locator(".vendor-editor")).toHaveCount(0);
    await expect(page.locator(".plugin-editor-param-unit")).toBeVisible();
    await expect(page.locator(".plugin-editor-param-unit")).toHaveText("0–1");
    const surface = theme === "dark" ? "rgb(22, 22, 24)" : "rgb(251, 250, 248)";
    await expect(bar).toHaveCSS("background-color", surface);
    await expect(bar.locator(".setting-name")).toHaveCSS("background-color", surface);
    if (output) await page.screenshot({ path: `${output}/fallback-${theme}.png`, animations: "disabled" });
    await bar.locator(".device-frame-power").click();
    await expect(bar.locator(".device-frame-power")).toHaveAttribute("aria-pressed", "false");
    await bar.locator(".setting-name").click();
    await expect(page.locator(".setting-popup")).toContainText("Desk");
  });
}
