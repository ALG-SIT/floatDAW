import { expect, test, type Locator } from "@playwright/test";
import { installTauriFixture } from "./tauriFixture";
import { runNativeMenuCommand } from "./workspaceHelpers";
import type {} from "../src/remoteBackend";
import type { PluginEditorState } from "../src/types";

test.use({ viewport: { width: 1440, height: 900 }, launchOptions: { args: ["--use-angle=swiftshader", "--enable-unsafe-swiftshader"] } });

async function expectDial(body: Locator, diameter: number) {
  await expect(body).toBeVisible();
  const style = await body.evaluate(node => {
    const face = node.querySelector(".knob-face")!;
    const needle = getComputedStyle(face.querySelector("i")!);
    const ring = getComputedStyle(node);
    const cap = getComputedStyle(face);
    return {
      width: parseFloat(ring.width), height: parseFloat(ring.height), ring: ring.backgroundImage,
      insets: [cap.top, cap.right, cap.bottom, cap.left].map(parseFloat), cap: cap.backgroundImage,
      innerRing: getComputedStyle(face, "::after").content !== "none" && getComputedStyle(face, "::after").display !== "none",
      needleWidth: needle.width, needleColor: needle.backgroundColor,
      accent: ring.getPropertyValue("--accent").trim(),
    };
  });
  expect(style.width).toBe(diameter);
  expect(style.height).toBe(diameter);
  expect(style.ring).toContain("conic-gradient");
  expect(style.cap).toContain("radial-gradient");
  for (const inset of style.insets) expect(inset / diameter).toBeCloseTo(3 / 28, 3);
  expect(style.innerRing).toBe(false);
  expect(style.needleWidth).toBe("2px");
  // Normalize the theme token the same way the browser serializes background colors.
  const accent = await body.evaluate((node, color) => {
    const probe = document.createElement("span");
    probe.style.color = color;
    node.append(probe);
    const result = getComputedStyle(probe).color;
    probe.remove();
    return result;
  }, style.accent);
  expect(style.needleColor).toBe(accent);
  return style;
}

for (const theme of ["light", "dark"]) {
  test(`channel and settings dials use the header design in ${theme}`, async ({ page }) => {
    await installTauriFixture(page, { tracks: [{
      track_id: "piano", name: "Piano", kind: "midi", gain_db: 0, pan: -0.5,
      mute: false, solo: false, effects: [], plugin_health: [], automation: [], clips: [],
    }] });
    await page.addInitScript(t => localStorage.setItem("float-theme-preference", t), theme);
    await page.goto("/");
    await expect(page.locator("html")).toHaveAttribute("data-theme", theme);
    await page.locator(".track-header-title").getByText("Piano", { exact: true }).click();
    await page.locator("#bottom-tab-mixer").click();
    const header = page.locator(".track-channel-controls-header");
    const dial = header.locator(".knob-control:not(.fader)");
    const pan = await expectDial(dial.locator(".knob-body"), 28);
    expect(pan.ring).toContain(`${pan.needleColor} 67.5deg, ${pan.needleColor} 135deg`);
    await expectDial(page.locator(".track-channel-controls-inspector .knob-body"), 36);
    await expectDial(page.locator(".mixer-strips .track-channel-controls-compact .knob-body").first(), 36);
    await expect(header.locator(".fader .knob-body")).toHaveCSS("background-image", "none");

    const slider = dial.getByRole("slider");
    await page.keyboard.press("Tab"); // activate keyboard focus styling before moving focus to the slider
    await slider.focus();
    await expect(dial.locator(".knob-body")).toHaveCSS("outline-style", "solid");
    await slider.dblclick();
    const entry = dial.getByRole("textbox");
    await expect(entry).toBeFocused();
    await expect(entry).toHaveCSS("width", "36px");
    await entry.press("Escape");
    await expect(slider).toHaveValue("-0.5");

    await runNativeMenuCommand(page, "view.settings");
    await page.getByRole("dialog").locator('[aria-controls="settings-audio-panel"]').click();
    const metronome = await expectDial(page.locator("#settings-audio-panel .knob-body"), 40);
    expect(metronome.ring).toContain(`${metronome.needleColor} 0deg, ${metronome.needleColor} 189deg`);
  });
}

for (const id of ["eq", "preamp"]) {
  test(`${id} dials preserve size and put band tints on the arc only`, async ({ page }) => {
    const param = id === "eq" ? "low_gain_db" : "input_gain_db";
    const params = id === "eq"
      ? [[param, -18, 18, 9], ["mid_gain_db", -18, 18, 0], ["mid_frequency_hz", 120, 8000, 1000], ["high_gain_db", -18, 18, 0]] as const
      : [[param, -60, 24, 6], ["mode", 0, 1, 0], ["drive_db", 0, 24, 0], ["output_gain_db", -60, 24, 0]] as const;
    const state: PluginEditorState = {
      instance_id: id, name: id, plugin_id: { backend: "built_in", id: `float.${id}` }, enabled: true,
      revision: 1, sample_rate: 48000, media_slots: [],
      parameters: params.map(([id, minimum, maximum, value]) => ({ id, minimum, maximum, value, name: id, unit: "", default_value: 0 })),
    };
    await page.setViewportSize({ width: 780, height: 600 });
    await installTauriFixture(page);
    await page.addInitScript(fixture => {
      const ipc = window.__TAURI_INTERNALS__!;
      const invoke = ipc.invoke;
      ipc.invoke = (command, args) => command === "get_plugin_editor_state" ? Promise.resolve(fixture) : invoke(command, args);
    }, state);
    await page.goto(`/?plugin-editor=${id}`);
    const { ring } = await expectDial(page.locator(`[data-param="${param}"] .knob-body`), id === "eq" ? 38 : 76);
    if (id === "eq") expect(ring).toContain("rgb(95, 179, 207) 135deg, rgb(95, 179, 207) 202.5deg");
  });
}
