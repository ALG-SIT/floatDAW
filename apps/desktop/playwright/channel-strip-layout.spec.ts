import { expect, test } from "@playwright/test";
import { installTauriFixture } from "./tauriFixture";
import type { TrackDetail } from "../src/types";

test.use({ viewport: { width: 1280, height: 1200 }, launchOptions: { args: ["--use-angle=swiftshader", "--enable-unsafe-swiftshader"] } });

function makeTrack(trackId: string, name: string, effectCount: number, kind: TrackDetail["kind"] = "audio"): TrackDetail {
  return {
    track_id: trackId,
    name,
    kind,
    gain_db: 0,
    pan: 0,
    mute: false,
    solo: false,
    effects: Array.from({ length: effectCount }, (_, index) => ({
      id: `${trackId}-effect-${index}`,
      stable_slot_id: `${trackId}-effect-${index}`,
      plugin_id: { backend: "built_in" as const, id: "float.chorus" },
      enabled: true,
      params: {},
      state_ref: null,
      latency_samples: 0,
    })),
    plugin_health: [],
    automation: [],
    clips: [],
  };
}

const layoutTracks = [
  makeTrack("zero", "Zero effects", 0),
  makeTrack("one", "One effect", 1),
  makeTrack("six", "Six effects", 6),
  makeTrack("long", "A Track Name That Is Much Longer Than The Mixer Strip", 1),
  makeTrack("master", "Master", 0, "master"),
];

test("short Mixer dock scrolls through the full strip and keeps control rows aligned", async ({ page }) => {
  await installTauriFixture(page, { tracks: layoutTracks });
  await page.addInitScript((trackIds: string[]) => {
    const ipc = window.__TAURI_INTERNALS__!;
    const invoke = ipc.invoke;
    ipc.invoke = async (command, args = {}) => command === "query_track_meters"
      ? trackIds.map(track_id => ({ track_id, peak_l: 0.1, peak_r: 0.08 }))
      : invoke(command, args);
  }, layoutTracks.map(track => track.track_id));
  await page.addInitScript(() => localStorage.setItem("float-bottom-height", "280"));
  await page.goto("/");
  await page.getByRole("tab", { name: "Mixer", exact: true }).click();

  const strips = page.locator(".mixer-strips");
  await expect.poll(() => strips.evaluate(node => node.clientHeight > 0 && node.scrollHeight > node.clientHeight)).toBe(true);
  const cards = strips.locator(".channel-strip");
  await expect(cards).toHaveCount(5);

  const alignedRows = [
    ".channel-strip-inserts",
    ".mixer-routing, .master-detail-dock",
    ".mixer-output-row",
    ".knob-control",
    ".channel-fader",
    ".channel-buttons",
    ".strip-name",
  ];
  for (const selector of alignedRows) {
    const tops: number[] = [];
    for (const card of await cards.all()) {
      const box = await card.locator(selector).boundingBox();
      expect(box, `${selector} should exist in every strip`).not.toBeNull();
      tops.push(box!.y);
    }
    expect(Math.max(...tops) - Math.min(...tops), `${selector} baseline`).toBeLessThan(1);
  }

  const firstStrip = cards.nth(0);
  const ordered = [
    ".channel-strip-inserts",
    ".mixer-routing, .master-detail-dock",
    ".mixer-output-row",
    ".knob-control",
    ".fader-readout-above",
    ".fader-travel",
    ".channel-buttons",
    ".strip-name",
  ];
  let previousBottom = -Infinity;
  for (const selector of ordered) {
    const box = await firstStrip.locator(selector).boundingBox();
    expect(box, `${selector} should be measurable`).not.toBeNull();
    expect(box!.y).toBeGreaterThanOrEqual(previousBottom - 2);
    previousBottom = box!.y + box!.height;
  }

  for (const card of await cards.all()) {
    const output = card.locator(".mixer-output-row");
    await expect(output).toContainText("Output");
    const fader = card.locator(".fader-travel");
    const meter = card.locator(".channel-fader .peak-meter.vertical");
    const [faderBox, meterBox] = await Promise.all([fader.boundingBox(), meter.boundingBox()]);
    expect(faderBox).not.toBeNull();
    expect(meterBox).not.toBeNull();
    expect(faderBox!.height).toBeGreaterThan(90);
    expect(Math.abs((faderBox!.y + faderBox!.height) - (meterBox!.y + meterBox!.height))).toBeLessThan(2);
  }

  await strips.evaluate(node => { node.scrollTop = node.scrollHeight; });
  const lastStrip = cards.last();
  await expect(lastStrip.locator(".channel-buttons")).toBeInViewport();
  await expect(lastStrip.locator(".strip-name")).toBeInViewport();
  await expect(lastStrip.locator(".strip-name")).toHaveText("Master");
});

test("Inspector keeps plugin, routing, output, channel controls and identity in vertical order", async ({ page }) => {
  await installTauriFixture(page, { tracks: layoutTracks });
  await page.goto("/");
  await page.getByRole("tab", { name: "Mixer", exact: true }).click();
  await page.locator(".mixer-strips .channel-strip").nth(2).click();

  const browser = page.locator(".browser-pane");
  if (!(await browser.isVisible())) await page.getByRole("button", { name: "Browser", exact: true }).click();
  await browser.getByRole("tab", { name: "Inspector", exact: true }).click();

  const inspector = page.locator("#browser-panel-inspector .ci-track-panel");
  await expect(inspector).toBeVisible();
  await expect(inspector.locator(".ci-device-section .device-chain-item")).toHaveCount(6);
  const selectors = [
    ".ci-device-section",
    ".ci-routing-controls",
    ".ci-output-route",
    ".ci-channel-control-wrap .knob-control",
    ".ci-channel-control-wrap .fader-readout-above",
    ".ci-channel-control-wrap .fader-travel",
    ".ci-channel-control-wrap .channel-buttons",
    ".ci-track-header",
  ];
  let previousBottom = -Infinity;
  for (const selector of selectors) {
    const box = await inspector.locator(selector).boundingBox();
    expect(box, `${selector} should exist in the selected-track Inspector`).not.toBeNull();
    expect(box!.y).toBeGreaterThanOrEqual(previousBottom - 1);
    previousBottom = box!.y + box!.height;
  }
  await expect(inspector.locator(".ci-track-name-input")).toHaveValue("Six effects");

  await page.locator(".mixer-strips .channel-strip.master-strip").click();
  await expect(inspector.locator(".ci-track-name-input")).toHaveValue("Master");
  await expect(inspector.locator(".ci-device-section")).toBeVisible();
  await expect(inspector.locator(".ci-output-route")).toContainText("Stereo");
  const masterOrder = [".ci-device-section", ".ci-output-route", ".ci-channel-control-wrap .knob-control", ".ci-channel-control-wrap .fader-travel", ".ci-channel-control-wrap .channel-buttons", ".ci-track-header"];
  let masterBottom = -Infinity;
  for (const selector of masterOrder) {
    const box = await inspector.locator(selector).boundingBox();
    expect(box, `${selector} should exist in the Master Inspector`).not.toBeNull();
    expect(box!.y).toBeGreaterThanOrEqual(masterBottom - 1);
    masterBottom = box!.y + box!.height;
  }
});

test("Mixer fader extends when the dock is resized taller than its short-dock baseline", async ({ page }) => {
  await installTauriFixture(page, { tracks: [layoutTracks[0]] });
  await page.addInitScript(() => localStorage.setItem("float-bottom-height", "280"));
  await page.goto("/");
  await page.getByRole("tab", { name: "Mixer", exact: true }).click();
  const fader = page.locator(".mixer-strips .fader-travel");
  const initialHeight = (await fader.boundingBox())!.height;
  const separator = page.locator(".resizer-bottom");
  await separator.focus();
  for (let index = 0; index < 50; index += 1) await separator.press("ArrowUp");
  await expect.poll(async () => (await fader.boundingBox())!.height).toBeGreaterThan(initialHeight + 40);
});


test("Mixer power buttons stay within their insert row in both enabled and bypassed states", async ({ page }) => {
  const track = makeTrack("power", "Power bounds", 2);
  track.effects[1].enabled = false;
  await installTauriFixture(page, { tracks: [track] });
  await page.goto("/");
  await page.getByRole("tab", { name: "Mixer", exact: true }).click();
  const buttons = page.locator(".mixer-strips .insert-bypass-toggle");
  await expect(buttons).toHaveCount(2);
  for (const button of await buttons.all()) {
    await button.scrollIntoViewIfNeeded();
    const bounds = await button.evaluate(element => {
      const button = element.getBoundingClientRect();
      const row = element.closest(".insert-slot")!.getBoundingClientRect();
      return { top: button.top - row.top, bottom: row.bottom - button.bottom, left: button.left - row.left, right: row.right - button.right, height: button.height };
    });
    expect(bounds.top).toBeGreaterThanOrEqual(0);
    expect(bounds.bottom).toBeGreaterThanOrEqual(0);
    expect(bounds.left).toBeGreaterThanOrEqual(0);
    expect(bounds.right).toBeGreaterThanOrEqual(0);
    expect(bounds.height).toBeLessThanOrEqual(16);
    await expect(button).toHaveCSS("background-color", "rgba(0, 0, 0, 0)");
  }
  await page.locator(".track-header-title").getByText("Power bounds", { exact: true }).click();
  const inspectorRows = page.locator(".ci-device-section .plugin-insert-row");
  await expect(inspectorRows).toHaveCount(2);
  const styleOf = (element: Element) => {
    const row = getComputedStyle(element);
    const power = getComputedStyle(element.querySelector(".plugin-insert-power")!);
    return { height: row.height, padding: row.padding, columns: row.gridTemplateRows, radius: row.borderRadius, background: row.backgroundColor, powerBackground: power.backgroundColor, powerHeight: power.height };
  };
  expect(await inspectorRows.first().evaluate(styleOf)).toEqual(await page.locator(".mixer-strips .plugin-insert-row").first().evaluate(styleOf));
  for (const power of await inspectorRows.locator(".plugin-insert-power").all()) {
    await expect(power).toHaveCSS("background-color", "rgba(0, 0, 0, 0)");
  }
});


test("dynamics inserts keep the same row height as other plugins", async ({ page }) => {
  const track = makeTrack("dynamics", "Dynamics", 4);
  ["float.eq", "float.comp", "float.limiter", "float.gate"].forEach((id, index) => { track.effects[index].plugin_id.id = id; });
  await installTauriFixture(page, { tracks: [track] });
  await page.goto("/");
  await page.getByRole("tab", { name: "Mixer", exact: true }).click();
  const rows = page.locator(".mixer-strips .plugin-insert-row");
  await expect(rows).toHaveCount(4);
  for (const row of await rows.all()) {
    expect((await row.boundingBox())!.height).toBe(20);
    await expect(row.locator(".dynamics-gr-meter")).toHaveCount(0);
  }
  await page.locator(".track-header-title").getByText("Dynamics", { exact: true }).click();
  const inspectorRows = page.locator(".ci-device-section .plugin-insert-row");
  await expect(inspectorRows).toHaveCount(4);
  for (const row of await inspectorRows.all()) expect((await row.boundingBox())!.height).toBe(20);
  const parameters = page.getByTestId("ci-plugin-parameters");
  await parameters.locator(":scope > summary").click();
  const compressor = parameters.locator(".ci-plugin-parameter-details").nth(1);
  await compressor.locator(":scope > summary").click();
  await expect(page.locator(".dynamics-gr-meter")).toHaveCount(0);
});
