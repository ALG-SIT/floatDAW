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
    await page.setViewportSize({ width: 780, height: 500 });
    const messages: string[] = [];
    await page.exposeFunction("recordIPC", (message: string) => messages.push(message));
    // 同一窓の兄弟WebViewを再現。背面のボタンで、外側の最初のクリックが届くか確認する。
    await page.setContent(`<style>body{margin:0} iframe{display:block;border:none} #popup{position:absolute}</style>
      <iframe id="bar" width="100%" height="80"></iframe>
      <button style="width:100%;height:420px" onclick="this.textContent='clicked'">vendor</button>
      <iframe id="popup" style="display:none" width="232" height="160"></iframe>`);
    await page.evaluate(html => {
      const bar = document.querySelector<HTMLIFrameElement>("#bar")!;
      const popup = document.querySelector<HTMLIFrameElement>("#popup")!;
      const send = (message: string) => {
        Reflect.get(window, "recordIPC")(message);
        if (message.startsWith("popup:")) {
          const [, x, y] = message.split(":");
          Object.assign(popup.style, { display: "block", left: `${x}px`, top: `${y}px` });
          popup.contentWindow!.focus();
          Reflect.get(popup.contentWindow!, "openMenu")();
        } else if (message.startsWith("height:")) {
          popup.height = String(Math.min(360, Number(message.slice(7))));
        } else if (message === "collapse" || message === "dismiss") {
          popup.style.display = "none";
          Reflect.get(bar.contentWindow!, "menuClosed")(message === "collapse");
        }
      };
      for (const frame of [bar, popup]) {
        const child = frame.contentWindow!;
        child.document.open();
        Reflect.set(child, "ipc", { postMessage: send });
        Reflect.set(child, "isSettingsPopup", frame === popup);
        child.document.write(html);
        child.document.close();
      }
    }, strip);
    const bar = page.frameLocator("#bar");
    const menu = page.frameLocator("#popup");
    await expect.poll(() => messages.filter(m => m === "ready").length).toBe(2);
    const projection = {
      ticket: "c201216f-8ecd-44fe-b06e-7df7c672544f", japanese: true, dark: theme === "dark", enabled: true,
      previous: false, more: true, recall: true, selected: null, error: false,
      rows: [{ name: "Warm Pad", bank: "Keys" }, { name: "<img src=x>", bank: null }],
    };
    const project = (values: Partial<typeof projection>, reset = false) => page.evaluate(([data, fresh]) => {
      for (const frame of document.querySelectorAll("iframe")) Reflect.get(frame.contentWindow!, "projectSettings")(data, fresh);
    }, [{ ...projection, ...values }, reset]);
    const expectIntent = async (action: object) => {
      await expect.poll(() => messages.filter(m => m.startsWith("{")).at(-1)).toBe(JSON.stringify({ ticket: projection.ticket, action }));
    };
    await project({ rows: [], more: false }, true);
    await expect(bar.locator("#prev")).toBeDisabled();
    await expect(bar.locator("#next")).toBeDisabled();
    await expect.poll(() => messages.at(-1)).toBe("painted");
    const header = bar.locator("header");
    const power = bar.locator("#power");
    const settings = bar.locator("#settings");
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
    expect(messages).toContain("popup:54:40");
    await expect(page.locator("#bar")).toHaveCSS("height", "80px");
    await project({});
    await expect(menu.locator("#choices img")).toHaveCount(0);
    await expect(menu.locator("#choices")).toContainText("<img src=x>");
    await project({ rows: [projection.rows[0], { name: "Desk", bank: null }] });
    await expect(header).toHaveCount(1);
    await expect.poll(async () => (await page.locator("#popup").boundingBox())?.height).toBeGreaterThan(160);
    expect(await page.locator("#popup").boundingBox()).toMatchObject({ x: 54, y: 40, width: 232 });
    expect((await page.locator("#popup").boundingBox())!.height).toBeLessThan(360);
    if (output) {
      await page.evaluate(() => new Promise<void>(done => requestAnimationFrame(() => requestAnimationFrame(() => done()))));
      await page.screenshot({ path: `${output}/menu-${theme}.png` });
    }
    await menu.locator("#choices button").first().click();
    await expectIntent({ kind: "load", index: 0 });
    await expect(menu.locator("#panel")).toBeHidden();
    await project({});
    await bar.locator("#next").click();
    await expectIntent({ kind: "step", forward: true });
    await project({});
    await settings.press("ArrowDown");
    await expectIntent({ kind: "list", direction: 0 });
    await project({});
    await expect(menu.locator("#saveAs")).toBeFocused();
    await page.keyboard.press("End");
    await expect(menu.locator("#more")).toBeFocused();
    await menu.locator("#setDefault").click();
    await menu.locator("#sound").fill("Desk 1");
    await menu.locator("#save").click();
    await expectIntent({ kind: "save", name: "Desk 1", make_default: true });
    await project({ error: true });
    await expect(bar.getByRole("alert")).toBeVisible();
    await bar.getByRole("alert").click();
    await settings.click();
    await project({});
    await page.keyboard.press("Escape");
    await expect.poll(() => messages.at(-1)).toBe("collapse");
    await expect(settings).toBeFocused();
    await settings.click();
    await expect(menu.locator("#saveAs")).toBeFocused();
    await page.mouse.click(520, 130);
    await expect(page.locator("#popup")).toBeHidden();
    await expect(page.getByText("clicked")).toBeFocused();
    await expect(settings).toHaveAttribute("aria-expanded", "false");
    await page.setViewportSize({ width: 280, height: 80 });
    expect(await bar.locator("body").evaluate(body => body.scrollWidth)).toBe(280);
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
