import { expect, test, type Locator } from "@playwright/test";
import { installTauriFixture } from "./tauriFixture";
import { runNativeMenuCommand } from "./workspaceHelpers";
import type {} from "../src/remoteBackend";
import type { PluginEditorState } from "../src/types";

test.use({ viewport: { width: 1440, height: 900 }, launchOptions: { args: ["--use-angle=swiftshader", "--enable-unsafe-swiftshader"] } });
test.setTimeout(60_000);

async function expectDial(body: Locator, diameter: number, strip = false) {
  await expect(body).toBeVisible();
  const style = await body.evaluate(node => {
    const face = node.querySelector(".knob-face")!;
    const needle = getComputedStyle(face.querySelector("i")!);
    const ring = getComputedStyle(node);
    const cap = getComputedStyle(face);
    return {
      width: parseFloat(ring.width), height: parseFloat(ring.height), ring: ring.backgroundImage,
      insets: [cap.top, cap.right, cap.bottom, cap.left].map(parseFloat), cap: cap.backgroundImage,
      capBorder: cap.borderColor, capHeight: parseFloat(cap.height), capBorderWidth: parseFloat(cap.borderTopWidth),
      innerRing: getComputedStyle(face, "::after").content !== "none" && getComputedStyle(face, "::after").display !== "none",
      needleWidth: needle.width, needleHeight: parseFloat(needle.height), needleColor: needle.backgroundColor,
      hitWidth: parseFloat(getComputedStyle(node.querySelector("input.knob")!).width),
      hitHeight: parseFloat(getComputedStyle(node.querySelector("input.knob")!).height),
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
  if (strip) expect(style.needleHeight).toBe(10);
  else expect(style.needleHeight / (style.capHeight - 2 * style.capBorderWidth)).toBeCloseTo(0.4, 3);
  expect(style.hitWidth).toBe(style.width);
  expect(style.hitHeight).toBe(style.height);
  // Normalize the theme token the same way the browser serializes background colors.
  const accent = await body.evaluate((node, color) => {
    const probe = document.createElement("span");
    probe.style.color = color;
    node.append(probe);
    const result = getComputedStyle(probe).color;
    probe.remove();
    return result;
  }, style.accent);
  expect(style.ring).toContain(accent);
  const tokens = await body.evaluate(node => {
    const resolve = (token: string) => {
      const probe = document.createElement("span");
      probe.style.color = `var(${token})`;
      node.append(probe);
      const result = getComputedStyle(probe).color;
      probe.remove();
      return result;
    };
    return {
      theme: document.documentElement.dataset.theme,
      primary: resolve("--text-primary"),
      ring: resolve("--dial-ring"), capEdge: resolve("--dial-cap-edge"),
      groove: resolve("--fader-track-bg"), grooveEdge: resolve("--fader-track-edge"),
    };
  });
  expect(style.needleColor).toBe(strip ? tokens.primary : accent);
  if (tokens.theme === "dark") {
    expect(tokens.ring).toBe("rgb(10, 10, 11)");
    expect(tokens.capEdge).toBe("rgb(44, 44, 48)");
  } else {
    expect(tokens.ring).toBe(tokens.groove);
    expect(tokens.capEdge).toBe(tokens.grooveEdge);
  }
  expect(style.ring).toContain(tokens.ring);
  expect(style.capBorder).toBe(tokens.capEdge);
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
    // Inspector and mixer share the same fixed pan geometry.
    await expectDial(page.locator(".inspector-strip:first-child .track-channel-controls-compact .knob-body"), 34, true);
    await expectDial(page.locator(".mixer-strips .track-channel-controls-compact .knob-body").first(), 34, true);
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
    // メトロノーム音量は設定ではなくメトロノームのポップオーバーにある。
    await expect(page.locator("#settings-audio-panel .knob-body")).toHaveCount(0);
    await page.keyboard.press("Escape");
    await page.locator(".transport-metronome").click({ button: "right" });
    await expect(page.locator(".metronome-menu").getByRole("slider", { name: /Volume|音量/ })).toBeVisible();
  });
}

for (const theme of ["light", "dark"]) {
  test(`send drag target covers the compact dB readout in ${theme}`, async ({ page }) => {
    const piano = {
      track_id: "piano", name: "Piano", kind: "midi" as const, gain_db: 0, pan: 0,
      mute: false, solo: false, effects: [], plugin_health: [], automation: [], clips: [],
    };
    const master = { ...piano, track_id: "master", name: "Master", kind: "master" as const };
    await installTauriFixture(page, {
      tracks: [piano, master],
      sends: [{ source: "piano", destination: "master", gain: 0, enabled: true, pre_fader: false, source_output: null, destination_input: null }],
    });
    await page.addInitScript(t => localStorage.setItem("float-theme-preference", t), theme);
    await page.goto("/");
    await page.locator(".track-header-title").getByText("Piano", { exact: true }).click();
    await page.getByRole("tab", { name: "Sends", exact: true }).click();
    const control = page.locator(".ci-routing-controls .send-controls .knob-control");
    const value = control.locator(".knob-value");
    await expect(value).toBeVisible();
    await expect(value).toHaveText("0 dB");
    await expect(control.locator(".knob-body")).toHaveCSS("opacity", "0");
    const box = await value.boundingBox();
    expect(box).toMatchObject({ width: 54, height: 24 });
    expect(await control.locator("input.knob").boundingBox()).toEqual(box);
  });

  test(`synth dials use the same design in ${theme}`, async ({ page }) => {
    const state: PluginEditorState = {
      instance_id: "synth-unified", name: "float.synth", plugin_id: { backend: "built_in", id: "float.synth" }, enabled: true,
      revision: 1, sample_rate: 48_000, media_slots: [],
      parameters: [
        { id: "waveform", name: "Waveform", unit: "choice", minimum: 0, maximum: 3, default_value: 0, value: 0 },
        { id: "attack_ms", name: "Attack", unit: "ms", minimum: 1, maximum: 5000, default_value: 10, value: 25 },
      ],
    };
    await page.setViewportSize({ width: 900, height: 700 });
    await installTauriFixture(page);
    await page.addInitScript(({ fixture, theme }) => {
      localStorage.setItem("float-theme-preference", theme);
      const ipc = window.__TAURI_INTERNALS__!;
      const invoke = ipc.invoke;
      ipc.invoke = (command, args) => command === "get_plugin_editor_state" ? Promise.resolve(fixture) : invoke(command, args);
    }, { fixture: state, theme });
    await page.goto("/?plugin-editor=synth-unified");
    await expectDial(page.locator('[data-param="attack_ms"] .knob-body'), 38);
  });

  test(`generic plugin dials use the same design in ${theme}`, async ({ page }) => {
    const state: PluginEditorState = {
      instance_id: "generic-unified", name: "Generic VST3", plugin_id: { backend: "vst3", id: "vst3:Vendor.Generic" }, enabled: true,
      revision: 1, sample_rate: 48_000, media_slots: [],
      parameters: [{ id: "mix", name: "Dry/Wet", unit: "normalized", minimum: 0, maximum: 1, default_value: 0.5, value: 0.8 }],
    };
    await installTauriFixture(page);
    await page.addInitScript(({ fixture, theme }) => {
      localStorage.setItem("float-theme-preference", theme);
      const ipc = window.__TAURI_INTERNALS__!;
      const invoke = ipc.invoke;
      ipc.invoke = (command, args) => command === "get_plugin_editor_state" ? Promise.resolve(fixture) : invoke(command, args);
    }, { fixture: state, theme });
    await page.goto("/?plugin-editor=generic-unified");
    await expectDial(page.locator(".plugin-editor-param-item .knob-body"), 40);
  });
}

for (const id of ["eq", "preamp"]) {
  test(`${id} dials preserve size and use the common accent`, async ({ page }) => {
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
    await expectDial(page.locator(`[data-param="${param}"] .knob-body`), id === "eq" ? 38 : 76);
  });
}