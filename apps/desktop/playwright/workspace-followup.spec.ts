import { expect, test } from "@playwright/test";
import { installTauriFixture } from "./tauriFixture";
import { runNativeMenuCommand } from "./workspaceHelpers";
import type { TrackDetail } from "../src/types";

test.use({ viewport: { width: 1280, height: 1200 }, launchOptions: { args: ["--use-angle=swiftshader", "--enable-unsafe-swiftshader"] } });

const track: TrackDetail = {
  track_id: "piano", name: "Piano", kind: "midi", gain_db: 0, pan: 0,
  mute: false, solo: false, effects: [], plugin_health: [], automation: [], clips: [],
};

test("mixer fader and meters stay aligned at fixed size as the editor expands", async ({ page }, testInfo) => {
  await installTauriFixture(page, { tracks: [track] });
  await page.addInitScript(() => {
    const ipc = window.__TAURI_INTERNALS__!;
    const invoke = ipc.invoke;
    ipc.invoke = async (command, args = {}) => command === "query_track_meters"
      ? [{ track_id: "piano", peak_l: 0.1, peak_r: 0.08 }]
      : invoke(command, args);
  });
  await page.addInitScript(() => localStorage.setItem("float-bottom-height", "280"));
  await page.goto("/");
  await page.getByRole("tab", { name: "Mixer", exact: true }).click();
  const bank = page.locator(".mixer-strips");
  const strip = bank.locator(".channel-strip");
  const fader = strip.locator(".fader-travel");
  const meter = strip.locator(".channel-fader .peak-meter.vertical");
  const compactHeight = await bank.evaluate(el => el.clientHeight);
  expect((await strip.boundingBox())!.width).toBe(98);
  await strip.locator(".strip-header").hover();
  await page.mouse.wheel(0, 600);
  await expect.poll(() => bank.evaluate(el => el.scrollTop)).toBeGreaterThan(0);
  await expect(strip.locator(".channel-buttons")).toBeInViewport({ ratio: 1 });
  await expect(meter).toBeVisible();
  const initial = (await fader.boundingBox())!.height;
  const initialMeter = (await meter.boundingBox())!.height;
  await page.screenshot({ path: testInfo.outputPath("mixer-compact.png") });
  const separator = page.locator(".resizer-bottom");
  await separator.focus();
  for (let i = 0; i < 50; i++) await separator.press("ArrowUp");
  await page.screenshot({ path: testInfo.outputPath("mixer-expanded.png") });
  const expanded = (await fader.boundingBox())!.height;
  const expandedMeter = (await meter.boundingBox())!.height;
  const [faderBox, meterBox] = await Promise.all([fader.boundingBox(), meter.boundingBox()]);
  await testInfo.attach("mixer-resize-measurements", { body: JSON.stringify({ viewport: "1280x1200", dockStartsAt: "280px", faderBeforePx: initial, faderAfterPx: expanded, meterBeforePx: initialMeter, meterAfterPx: expandedMeter }), contentType: "application/json" });
  expect(await bank.evaluate(el => el.clientHeight) - compactHeight).toBeGreaterThan(40);
  expect((await strip.boundingBox())!.width).toBe(98);
  expect(expanded).toBe(initial);
  expect(expandedMeter).toBe(initialMeter);
  expect(expanded).toBe(202);
  await expect(fader).toBeInViewport({ ratio: 1 });
  await expect(meter).toBeInViewport({ ratio: 1 });
  expect(Math.abs(faderBox!.y - meterBox!.y)).toBeLessThan(2);
  expect(Math.abs((faderBox!.y + faderBox!.height) - (meterBox!.y + meterBox!.height))).toBeLessThan(2);
});

test("loop and return-to-start stay directly accessible and use the backend contract", async ({ page }) => {
  await installTauriFixture(page, { tracks: [track] });
  await page.addInitScript(() => {
    const ipc = window.__TAURI_INTERNALS__!;
    const invoke = ipc.invoke;
    const calls: Array<{ command: string; args: Record<string, unknown> }> = [];
    let position = 48_000;
    let loop = false;
    const decorate = (state: Record<string, unknown>) => ({ ...state, transport: {
      ...(state.transport as object), position_sample: position, loop_enabled: loop, loop_start: 0, loop_end: 96_000,
    } });
    ipc.invoke = async (command, args = {}) => {
      if (command === "test_calls") return calls;
      if (command === "query_state") return decorate(await invoke(command, args) as Record<string, unknown>);
      calls.push({ command, args });
      if (command === "apply_batch") {
        const batch = args.batch as { commands: Array<{ kind: string; payload: { enabled?: boolean } }> };
        const entry = batch.commands.find(item => item.kind === "set_loop_region");
        if (entry) loop = !!entry.payload.enabled;
      }
      if (command === "transport_control") {
        const action = args.action as { action: string; sample?: number };
        if (action.action === "seek") position = action.sample ?? position;
        return { playing: false, position_sample: position, loop_enabled: loop, loop_start: 0, loop_end: 96_000 };
      }
      return invoke(command, args);
    };
  });
  await page.goto("/");
  const loop = page.getByRole("button", { name: "Toggle Loop", exact: true });
  await expect(loop).toBeVisible();
  await loop.click();
  await expect(loop).toHaveAttribute("aria-pressed", "true");
  await loop.click();
  await expect(loop).toHaveAttribute("aria-pressed", "false");
  const home = page.getByRole("button", { name: "Return to start", exact: true });
  await home.click();
  const elapsed = page.locator(".transport-display .transport-readout").filter({ has: page.getByText("Time", { exact: true }) });
  await expect(elapsed.locator("strong")).toHaveText("0:00.0");
  const calls = await page.evaluate(() => window.__TAURI_INTERNALS__!.invoke("test_calls"));
  expect(calls).toContainEqual({ command: "transport_control", args: { action: { action: "seek", sample: 0 } } });
});

test("browser categories work, search has one frame and instrument menu never moves content", async ({ page }) => {
  await installTauriFixture(page, { tracks: [track] });
  await page.goto("/");
  const browserPane = page.locator(".browser-pane");
  if (!(await browserPane.isVisible())) await page.getByRole("button", { name: "Browser", exact: true }).click();
  const browser = page.getByRole("complementary", { name: "Browser", exact: true });
  await expect(browser).toBeVisible();
  await page.getByRole("tab", { name: "Mixer", exact: true }).click();
  await page.locator(".mixer-strips .strip-name").click();
  await browser.getByRole("tab", { name: "Inspector", exact: true }).click();
  const search = browser.getByRole("searchbox");
  await expect(search).toHaveCount(0);
  await browser.getByRole("tab", { name: "Sections", exact: true }).click();
  await expect(search).toHaveCount(0);
  await page.keyboard.press(process.platform === "darwin" ? "Meta+f" : "Control+f");
  await expect(search).toBeFocused();
  await expect(search).toHaveCSS("background-color", "rgba(0, 0, 0, 0)");
  await expect(browser.locator(".search-field")).toHaveCSS("border-top-width", "1px");
  expect(await search.evaluate(node => getComputedStyle(node).borderWidth)).toBe("0px");
  expect(await search.evaluate(node => getComputedStyle(node).outlineWidth)).toBe("0px");
  const tabs = browser.getByRole("tablist");
  const before = await tabs.boundingBox();
  await page.getByRole("tab", { name: "Mixer", exact: true }).click();
  const instrument = page.getByRole("button", { name: "Instrument browser", exact: true });
  await instrument.click();
  const picker = page.getByRole("dialog", { name: "Instrument browser" });
  await expect(picker).toBeVisible();
  expect(await tabs.boundingBox()).toEqual(before);
  expect(await picker.evaluate(node => node.parentElement === document.body)).toBe(true);
  await picker.getByRole("textbox").press("Escape");
  await expect(picker).toBeHidden();
  await expect(instrument).toBeFocused();
  await page.getByRole("tab", { name: "Inspector", exact: true }).click();
  await browser.getByRole("tab", { name: "Inspector", exact: true }).click();
  const names = browser.locator("#browser-panel-inspector").getByRole("textbox", { name: "Rename Piano" });
  await expect(names).toHaveCount(2);
  await expect(names.nth(0)).toHaveValue("Piano");
  await expect(names.nth(1)).toHaveValue("Piano");
  await browser.getByRole("tab", { name: "Loops", exact: true }).click();
  await search.fill("no-such-track");
  await expect(search).toHaveValue("no-such-track");
  await browser.getByRole("button", { name: "Clear search" }).click();
  await expect(search).toBeFocused();
  await browser.getByRole("tab", { name: "Loops", exact: true }).press("ArrowRight");
  await expect(browser.getByRole("tab", { name: "Sections", exact: true })).toBeFocused();
  await browser.getByRole("tab", { name: "Sections", exact: true }).press("Home");
  await expect(browser.getByRole("tab", { name: "Inspector", exact: true })).toBeFocused();
  await expect(names).toHaveCount(2);
  await expect(names.nth(0)).toHaveValue("Piano");
  await expect(names.nth(1)).toHaveValue("Piano");
  await page.screenshot({ path: "../../tmp/ux-followup/browser.png" });
  await browser.getByRole("tab", { name: "Loops", exact: true }).click();
  await search.focus();
  await search.press("Escape");
  await expect(browser).toBeHidden();
  await expect(page.getByRole("button", { name: "Browser", exact: true })).toBeFocused();
});

test("template and export dialogs contain focus and dismiss from fields", async ({ page }) => {
  await installTauriFixture(page, { tracks: [track] });
  await page.goto("/");
  await runNativeMenuCommand(page, "project.save_template");
  const dialog = page.getByRole("dialog");
  await expect(dialog.getByRole("textbox", { name: "Template name" })).toBeFocused();
  await page.setViewportSize({ width: 620, height: 440 });
  const box = (await dialog.boundingBox())!;
  expect(box.y).toBeGreaterThanOrEqual(0);
  expect(box.y + box.height).toBeLessThanOrEqual(440);
  expect(await dialog.evaluate(node => node.scrollWidth - node.clientWidth)).toBeLessThan(2);
  await page.screenshot({ path: "../../tmp/ux-followup/template-short.png" });
  await page.keyboard.press("Escape");
  await expect(dialog).toBeHidden();
  await runNativeMenuCommand(page, "transport.export");
  const output = page.locator(".export-audio-dialog input").first();
  await output.focus();
  await page.keyboard.press("Shift+Tab");
  await expect.poll(() => page.evaluate(() => !!document.activeElement?.closest(".export-audio-dialog"))).toBe(true);
  await output.focus();
  await output.press("Escape");
  await expect(page.locator(".export-audio-dialog")).toBeHidden();
});

test("recording options dismiss and tempo commits on blur without duplicate Enter commits", async ({ page }) => {
  await installTauriFixture(page, { tracks: [track] });
  await page.goto("/");
  const metronome = page.getByRole("button", { name: "Toggle Metronome", exact: true });
  await metronome.click({ button: "right" });
  const menu = page.getByRole("menu", { name: "Toggle Metronome", exact: true });
  await expect(menu.getByRole("menuitemradio", { name: "1 bar" })).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(menu).toBeHidden();
  await expect(metronome).toBeFocused();
  await page.evaluate(() => {
    const ipc = window.__TAURI_INTERNALS__!;
    const invoke = ipc.invoke;
    ipc.invoke = async (command, args) => {
      if (command === "apply_batch") document.body.dataset.tempoBatch = JSON.stringify(args);
      return invoke(command, args);
    };
  });
  const tempo = page.getByRole("textbox", { name: "BPM", exact: true });
  await tempo.dblclick();
  await tempo.fill("130");
  await tempo.press("Tab");
  await expect.poll(() => page.locator("body").getAttribute("data-tempo-batch")).toContain('"bpm":130');
  await tempo.dblclick();
  await tempo.fill("999");
  await tempo.press("Enter");
  await expect(tempo).toHaveValue("120");
});

test("command palette executes from the keyboard and cannot leak transport shortcuts", async ({ page }) => {
  await installTauriFixture(page, { tracks: [track] });
  await page.goto("/");
  const opener = page.getByRole("button", { name: "Commands", exact: true });
  await opener.click();
  const palette = page.locator(".command-palette");
  const search = palette.getByRole("combobox");
  await expect(search).toBeFocused();
  await search.fill("no-command");
  await expect(palette.getByRole("status")).toContainText("No commands found");
  await search.fill("Add audio track");
  await expect(palette.getByRole("option")).toHaveCount(1);
  await search.press("Enter");
  await expect(palette).toBeHidden();
  await expect(page.locator(".track-header")).toHaveCount(2);
  await expect(opener).toBeFocused();
  await opener.click();
  await palette.getByRole("combobox").press("Escape");
  await expect(palette).toBeHidden();
  await expect(opener).toBeFocused();
});

test("track menus support keyboard navigation and Escape abandons a renamed track", async ({ page }) => {
  await installTauriFixture(page, { tracks: [track] });
  await page.goto("/");
  const header = page.locator(".track-header").first();
  const trigger = header;
  await trigger.click({ button: "right" });
  const menu = page.getByRole("menu", { name: "Piano, more actions" });
  await expect(menu.getByRole("menuitem", { name: "Rename", exact: true })).toBeFocused();
  await page.keyboard.press("End");
  await expect(menu.getByRole("menuitem", { name: "Delete track", exact: true })).toBeFocused();
  await page.keyboard.press("Escape");
  await expect(menu).toBeHidden();
  await expect(trigger).toBeFocused();
  await header.locator(".track-header-title > strong").dblclick();
  const input = header.getByRole("textbox");
  await input.fill("Wrong name");
  await input.press("Escape");
  await expect(input).toBeHidden();
  await expect(header.locator(".track-header-title > strong")).toHaveText("Piano");
});


test("command palette uses its search row as the focus indicator", async ({ page }) => {
  await installTauriFixture(page, { tracks: [track] });
  await page.goto("/");
  await expect(page.locator(".track-headers")).toBeVisible();
  await page.locator(".status-commands").click();
  const palette = page.locator(".command-palette");
  const search = palette.getByRole("combobox");
  await expect(search).toBeFocused();
  await expect(search).toHaveCSS("border-top-width", "0px");
  await expect(search).toHaveCSS("background-color", "rgba(0, 0, 0, 0)");
  await expect(search).toHaveCSS("outline-style", "none");
  await expect(palette).toHaveCSS("border-top-width", "1px");
  await expect(palette.locator(":scope > label")).toHaveCSS("box-shadow", /inset/);
});
