import { expect, test } from "@playwright/test";
import { writeFile } from "node:fs/promises";
import { installTauriFixture } from "./tauriFixture";
import type { DesktopState, TrackDetail } from "../src/types";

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

for (const theme of ["dark", "light"] as const) {
  test(`FX rows and the add area share one well (${theme})`, async ({ page }) => {
    await page.emulateMedia({ colorScheme: theme });
    await installTauriFixture(page, { tracks: layoutTracks });
    await page.goto("/");
    await page.locator('.track-header[data-track-id="one"] .track-header-title').click();
    await page.getByRole("tab", { name: "Mixer", exact: true }).click();
    const mixer = page.locator(".mixer-strips .channel-strip");
    for (const strip of [mixer.first(), mixer.nth(1), page.locator(".inspector-strip").first()]) {
      const well = strip.locator(".effect-insert-group .inserts-list");
      await expect(well).toBeVisible();
      const add = well.locator(".inserts-add-btn");
      await expect(add).toHaveCSS("border-top-width", "0px");
      await expect(add).toHaveCSS("background-color", "rgba(0, 0, 0, 0)");
      expect(await well.evaluate(el => {
        const rect = el.getBoundingClientRect();
        return getComputedStyle(el).backgroundColor !== "rgba(0, 0, 0, 0)" &&
          Array.from(el.children).every(child => {
            const row = child.getBoundingClientRect();
            return row.left > rect.left && row.right < rect.right && row.top > rect.top && row.bottom < rect.bottom;
          });
      })).toBe(true);
    }
    await expect(mixer.nth(1).locator(".effect-insert-group .plugin-insert-row")).toHaveCount(1);
  });

  test(`shared strip shows independent gain and peak scales (${theme})`, async ({ page }, testInfo) => {
    await page.emulateMedia({ colorScheme: theme });
    await installTauriFixture(page, { tracks: layoutTracks });
    await page.addInitScript(() => {
      const ipc = window.__TAURI_INTERNALS__!;
      const invoke = ipc.invoke;
      ipc.invoke = async (command, args = {}) => command === "query_track_meters"
        ? [{ track_id: "zero", peak_l: 0.5, peak_r: 0.125 }] : invoke(command, args);
    });
    await page.goto("/");
    await page.locator("#bottom-tab-mixer").click();
    const card = page.locator(".mixer-strips .channel-strip").first();
    await card.locator(".fader-travel").focus();
    await page.keyboard.down("ArrowDown");
    await expect(card.locator(".fader-value")).toHaveText("-0.5 dB");
    await expect(card.locator(".strip-peak")).toHaveText("-6.0");
    await expect(card.locator(".strip-meter-scale i")).toHaveText(["0", "3", "6", "9", "12", "15", "18", "21", "24", "30", "35", "40", "50", "60"]);
    await card.locator(".knob-body").evaluate(el => {
      const bank = el.closest(".mixer-strips")!;
      bank.scrollTop += el.getBoundingClientRect().top - bank.querySelector(".strip-header")!.getBoundingClientRect().bottom - 6;
    });
    const geometry = await card.evaluate(el => Object.fromEntries([
      ".knob-body", ".fader-value", ".strip-peak", ".fader-travel", ".fader-travel span", ".peak-meter.vertical",
    ].map(selector => [selector, el.querySelector(selector)!.getBoundingClientRect().toJSON()])));
    await writeFile(testInfo.outputPath(`strip-${theme}.json`), JSON.stringify(geometry, null, 2));
    expect(geometry[".strip-peak"].y).toBe(geometry[".fader-value"].y);
    expect(geometry[".fader-travel"].y).toBe(geometry[".peak-meter.vertical"].y);
    await page.screenshot({ path: testInfo.outputPath(`strip-${theme}.png`) });
    await page.keyboard.up("ArrowDown");
  });

  test(`narrow Mixer keeps names and color lines with their columns (${theme})`, async ({ page }, testInfo) => {
    await page.setViewportSize({ width: 1024, height: 664 });
    await page.emulateMedia({ colorScheme: theme });
    const automated = makeTrack("six", "Six effects", 6);
    automated.automation = [{
      id: "fader-auto", target: { kind: "track_fader", track: "six" }, timebase: "musical",
      state: { state: "active" }, points: [{ at: { type: "musical", start: 0 }, value: -6 }],
    }];
    await installTauriFixture(page, {
      tracks: [...layoutTracks.slice(0, 2), automated, layoutTracks[3],
        ...Array.from({ length: 6 }, (_, i) => makeTrack(`extra-${i}`, `Track ${i + 5}`, 0)), layoutTracks[4]],
      transport: { playing: true, position_sample: 0, musical: { bar: 1, beat: 1, tick: 0 },
        loop_enabled: false, loop_start: 0, loop_end: 0, metronome_enabled: false, metronome_volume: 0.7 },
    });
    await page.addInitScript(() => {
      const ipc = window.__TAURI_INTERNALS__!;
      const invoke = ipc.invoke;
      const names = new Map<string, string>();
      ipc.invoke = async (command, args = {}) => {
        if (command === "query_state") {
          const state = await invoke(command, args) as DesktopState;
          return { ...state, revision: state.revision + names.size,
            tracks: state.tracks.map(track => ({ ...track, name: names.get(track.track_id) ?? track.name })) };
        }
        if (command === "apply_batch") {
          const batch = args.batch as { commands?: Array<{ kind: string; payload: { track: string; name: string } }> };
          for (const entry of batch.commands ?? []) {
            if (entry.kind === "rename_track") names.set(entry.payload.track, entry.payload.name);
          }
          const result = await invoke(command, args) as { revision: number };
          return { ...result, revision: result.revision + names.size };
        }
        if (command === "query_track_meters") return [{ track_id: "six", peak_l: 0.1, peak_r: 0.08 }];
        return invoke(command, args);
      };
    });
    await page.goto("/");
    const trackHeader = page.locator('.track-header[data-track-id="six"]');
    await trackHeader.locator(".track-color-chip").click();
    const colorButton = page.locator(".track-color-palette button").nth(2);
    const color = await colorButton.evaluate(node => getComputedStyle(node).backgroundColor);
    await colorButton.click();
    await page.getByRole("tab", { name: "Mixer", exact: true }).click();
    await expect(page.locator("html")).toHaveAttribute("data-theme", theme);

    const strips = page.locator(".mixer-strips");
    const card = strips.locator(".channel-strip").nth(2);
    const header = card.locator(".strip-header");
    await expect(header).toHaveCSS("border-top-color", color);
    const fx = card.locator(".effect-insert-group .inserts-list");
    expect(await fx.evaluate(el => el.getBoundingClientRect().top - el.closest(".strip-channel")!.getBoundingClientRect().top)).toBeCloseTo(66, 0);
    await expect(card.locator(".strip-name")).toHaveCSS("font-size", "11px");
    await expect(card.locator(".strip-input button")).toHaveCSS("width", "28px");
    await expect(fx.locator(".insert-name").first()).toHaveCSS("color", "rgb(255, 255, 255)");
    const arm = card.locator(".record-arm");
    await expect(arm).toHaveText("R");
    expect(await arm.evaluate(el => el.getBoundingClientRect().bottom < el.closest(".channel-buttons")!.querySelector("button:not(.record-arm)")!.getBoundingClientRect().top)).toBe(true);
    const measure = () => strips.evaluate(node => {
      const frame = node.getBoundingClientRect();
      const cards = Array.from(node.querySelectorAll(".channel-strip"), strip => {
        const card = strip.getBoundingClientRect();
        const title = strip.querySelector(".strip-header")!;
        const h = title.getBoundingClientRect();
        const name = title.firstElementChild!.getBoundingClientRect();
        const inserts = strip.querySelector(".channel-strip-inserts")!.getBoundingClientRect();
        return { x: card.x, w: card.width, gapLeft: h.left - card.left, gapRight: card.right - h.right,
          headerY: h.y - frame.y, nameOffset: name.y - h.y, insertOffset: inserts.x - h.x,
          gapAfterHeader: inserts.y - h.bottom, headerHeight: h.height, background: getComputedStyle(title).backgroundColor };
      });
      return { cards, x: node.scrollLeft, y: node.scrollTop, clientW: node.clientWidth, clientH: node.clientHeight,
        scrollW: node.scrollWidth, scrollH: node.scrollHeight };
    });
    const start = await measure();
    expect(start.scrollW).toBeGreaterThan(start.clientW);
    expect(start.scrollH).toBeGreaterThan(start.clientH);
    await strips.screenshot({ path: testInfo.outputPath(`mixer-${theme}-initial.png`) });
    const viewport = (await strips.boundingBox())!;
    await page.mouse.move(viewport.x + 70, viewport.y + 12);
    await page.mouse.wheel(165, 0);
    await expect.poll(async () => (await measure()).x).toBeGreaterThan(0);
    await page.mouse.wheel(0, 200);
    await expect.poll(async () => (await measure()).y).toBeGreaterThan(0);
    const scrolled = await measure();
    for (const [index, after] of scrolled.cards.entries()) {
      const before = start.cards[index];
      expect(after.w).toBe(98);
      expect(after.gapLeft).toBe(0);
      expect(after.gapRight).toBe(1);
      expect(after.headerY).toBeCloseTo(0, 0);
      expect(after.nameOffset).toBeCloseTo(3, 0);
      expect(after.insertOffset).toBe(4);
      expect(before.gapAfterHeader).toBeGreaterThanOrEqual(0);
      expect(after.x - before.x).toBeCloseTo(-scrolled.x, 0);
    }
    const name = header.getByRole("button", { name: "Six effects", exact: true });
    await name.dblclick();
    const input = header.getByRole("textbox");
    await input.fill("Do not save");
    await input.press("Escape");
    await expect(name).toBeInViewport();
    await name.press("F2");
    await input.fill("Renamed while scrolled");
    await input.press("Enter");
    await expect(header.getByRole("button", { name: "Renamed while scrolled" })).toBeInViewport();
    await expect(header).toHaveCSS("border-top-color", color);
    await expect(card.locator(".fader-value")).toHaveText("0.0 dB");
    await expect(card.locator(".mixer-live-gain")).toHaveText("Live —");
    await strips.evaluate(el => { el.scrollTop = el.scrollHeight; });
    await expect(card.locator(".peak-meter.vertical")).toBeInViewport();
    await strips.screenshot({ path: testInfo.outputPath(`mixer-${theme}-scrolled.png`) });
    const geometryPath = testInfo.outputPath("mixer-scroll-geometry.json");
    await writeFile(geometryPath, JSON.stringify({ theme, start, scrolled }, null, 2));
    await testInfo.attach("mixer-scroll-geometry", { path: geometryPath, contentType: "application/json" });
  });
}

test("short Mixer dock scrolls through the full strip and keeps control rows aligned", async ({ page }) => {
  await installTauriFixture(page, { tracks: layoutTracks });
  await page.addInitScript((trackIds: string[]) => {
    const ipc = window.__TAURI_INTERNALS__!;
    const invoke = ipc.invoke;
    ipc.invoke = async (command, args = {}) => command === "query_track_meters"
      ? trackIds.map(track_id => ({ track_id, peak_l: 0.1, peak_r: 0.08 }))
      : invoke(command, args);
  }, layoutTracks.map(track => track.track_id));
  await page.addInitScript(() => {
    const ipc = window.__TAURI_INTERNALS__!;
    const invoke = ipc.invoke;
    let gain: number | undefined;
    let revision = 0;
    ipc.invoke = async (command, args = {}) => {
      if (command === "query_state") {
        const state = await invoke(command, args) as { revision: number; tracks: Array<{ track_id: string; gain_db: number }> };
        return { ...state, revision: Math.max(state.revision, revision), tracks: state.tracks.map(track => track.track_id === "zero" && gain !== undefined ? { ...track, gain_db: gain } : track) };
      }
      if (command === "apply_batch") {
        const batch = args.batch as { commands?: Array<{ kind: string; payload: { track: string; value: { type: string; value: number } } }> };
        const entry = batch.commands?.find(item => item.kind === "set_track_param" && item.payload.track === "zero" && item.payload.value.type === "volume");
        if (entry) { gain = entry.payload.value.value; revision += 1; }
        const result = await invoke(command, args) as { revision: number };
        return { ...result, revision: Math.max(result.revision, revision) };
      }
      return invoke(command, args);
    };
  });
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
    ".strip-name",
    ".channel-strip-inserts",
    ".mixer-routing, .master-detail-dock",
    ".mixer-output-row",
    ".knob-control",
    ".fader-readout-above",
    ".fader-travel",
    ".channel-buttons",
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
    expect(faderBox).toMatchObject({ width: 48, height: 202 });
    expect(meterBox).toMatchObject({ width: 13, height: 202 });
    // Usability is checked below by scrolling and operating both travel endpoints.
    expect(Math.abs((faderBox!.y + faderBox!.height) - (meterBox!.y + meterBox!.height))).toBeLessThan(2);
  }

  const travel = firstStrip.locator(".fader-travel");
  await travel.evaluate(el => {
    const bank = el.closest(".mixer-strips")!;
    const header = bank.querySelector(".strip-header")!;
    bank.scrollTop += el.getBoundingClientRect().top - header.getBoundingClientRect().bottom - 1;
  });
  const travelBox = (await travel.boundingBox())!;
  const containerBox = (await strips.boundingBox())!;
  expect((await firstStrip.locator(".strip-header").boundingBox())!.y).toBeCloseTo(containerBox.y, 0);
  expect(travelBox.y).toBeGreaterThanOrEqual(containerBox.y);
  const x = travelBox.x + travelBox.width / 2;
  for (const bound of ["max", "min"]) {
    // A 280px dock has only 200px below its sticky header. Scroll to each end.
    if (bound === "min") await strips.evaluate(el => { el.scrollTop = el.scrollHeight; });
    const box = (await travel.boundingBox())!;
    const y = bound === "max" ? box.y + 1 : box.y + box.height - 2;
    expect(y).toBeGreaterThanOrEqual((await firstStrip.locator(".strip-header").boundingBox())!.y);
    expect(y).toBeLessThan(containerBox.y + containerBox.height);
    expect(await page.evaluate(([px, py]) => !!document.elementFromPoint(px, py)?.closest(".fader-travel"), [x, y])).toBe(true);
    await page.mouse.click(x, y);
    await expect.poll(async () => {
      const value = Number(await travel.getAttribute("aria-valuenow"));
      return bound === "max" ? value > 5 : value < -80;
    }).toBe(true);
  }

  await strips.evaluate(node => { node.scrollTop = node.scrollHeight; });
  const lastStrip = cards.last();
  await expect(lastStrip.locator(".channel-buttons")).toBeInViewport();
  await expect(lastStrip.locator(".strip-name")).toBeInViewport();
  await expect(lastStrip.locator(".strip-name")).toHaveText("Master");
});

test("Inspector keeps identity above the inserts and separates the fader from its meter", async ({ page }) => {
  await installTauriFixture(page, { tracks: layoutTracks });
  await page.goto("/");
  await page.locator(".track-header-title").getByText("Six effects", { exact: true }).click();
  const inspector = page.getByTestId("ci-track-panel");
  const channel = inspector.getByRole("tab", { name: "Channel", exact: true });
  await expect(channel).toHaveAttribute("aria-selected", "true");
  const name = inspector.getByTestId("ci-track-name");
  await expect(name).toHaveValue("Six effects");
  const strip = inspector.locator(".inspector-strip").first();
  expect((await name.boundingBox())!.y).toBeLessThan((await strip.locator(".channel-strip-inserts").boundingBox())!.y);
  const fx = strip.locator(".effect-insert-group .inserts-list");
  expect(await fx.evaluate(el => [el.clientHeight, el.scrollHeight > el.clientHeight])).toEqual([67, true]);
  await fx.locator(".plugin-insert-add").scrollIntoViewIfNeeded();
  expect(await fx.evaluate(el => el.scrollTop)).toBeGreaterThan(0);
  const panBody = (await strip.locator(".track-channel-controls-compact > .knob-control .knob-body").boundingBox())!;
  const pan = strip.locator(".track-channel-controls-compact > .knob-control input.knob");
  const panHit = (await pan.boundingBox())!;
  expect(panBody.width).toBe(34);
  expect(panBody.height).toBe(34);
  expect(panHit).toMatchObject({ x: panBody.x, y: panBody.y, width: 34, height: 34 });
  const edge = { x: panBody.x + panBody.width - 2, y: panBody.y + panBody.height / 2 };
  expect(await pan.evaluate((input, { x, y }) => [
    document.elementFromPoint(x, y) === input,
    document.elementFromPoint(x + 4, y) === input,
  ], edge)).toEqual([true, false]);
  await page.mouse.move(edge.x, edge.y);
  await page.mouse.down();
  await page.mouse.move(edge.x, edge.y - 24);
  await expect(pan).toHaveAttribute("aria-valuetext", "R19");
  await page.mouse.up();
  await expect(strip.locator(".knob-value")).toBeVisible();
  const channelButtons = await strip.locator(".channel-buttons > button").evaluateAll(nodes => nodes.map(node => node.getBoundingClientRect().toJSON()));
  expect(channelButtons).toHaveLength(4);
  await expect(strip.locator(".input-monitor")).toBeDisabled();
  expect(channelButtons[0].y).toBe(channelButtons[1].y);
  expect(channelButtons[2].y).toBe(channelButtons[3].y);
  expect(channelButtons[2].bottom).toBeLessThan(channelButtons[0].top);
  expect(channelButtons[0].x).toBeLessThan(channelButtons[1].x);
  expect(channelButtons[0].x).toBe(channelButtons[2].x);
  expect(channelButtons[1].x).toBe(channelButtons[3].x);
  for (const button of channelButtons) expect([button.width, button.height]).toEqual([24, 21]);
  const slider = strip.locator(".fader-travel");
  await slider.scrollIntoViewIfNeeded();
  const idleTravel = (await slider.boundingBox())!;
  await page.evaluate(async (id) => {
    // @ts-expect-error Vite root import in the actual browser.
    const meter = await import("/src/meteringStore.ts");
    meter.updateMetering({ tracks: { [id]: [0.5, 0.4] } });
  }, layoutTracks[2].track_id);
  const peakMeter = strip.locator(".peak-meter.vertical");
  await expect(peakMeter).toBeVisible();
  expect(await slider.boundingBox()).toEqual(idleTravel);
  expect(idleTravel).toMatchObject({ width: 48, height: 202 });
  const unityTick = (await strip.locator(".fader-tick-unity").boundingBox())!;
  for (const [y, value] of [
    [idleTravel.y - 10, "6"],
    [idleTravel.y + idleTravel.height + 10, "-90"],
    [unityTick.y + unityTick.height / 2, "0"],
  ] as const) {
    const x = idleTravel.x + idleTravel.width / 2;
    await page.mouse.move(x, idleTravel.y + idleTravel.height / 2);
    await page.mouse.down();
    await page.mouse.move(x, y, { steps: 3 });
    await expect(slider).toHaveAttribute("aria-valuenow", value);
    const thumb = (await slider.locator("span").boundingBox())!;
    const meter = (await peakMeter.boundingBox())!;
    expect(meter.x - thumb.x - thumb.width).toBeGreaterThanOrEqual(4);
    await page.mouse.up();
  }
  await channel.press("ArrowRight");
  await expect(inspector.locator(".ci-device-section .device-chain-item")).toHaveCount(6);
  await page.reload();
  await page.getByRole("tab", { name: "Mixer", exact: true }).click();
  await page.locator(".mixer-strips").getByRole("button", { name: "Six effects", exact: true }).click();
  await expect(inspector.getByRole("tab", { name: "Inserts" })).toHaveAttribute("aria-selected", "true");
  await page.getByRole("tab", { name: "Mixer", exact: true }).click();
  await page.locator(".master-strip").getByRole("button", { name: "Master", exact: true }).click();
  await expect(name).toHaveValue("Master");
  await expect(inspector.getByTestId("ci-track-output")).toContainText("Stereo");
  await expect(inspector.getByRole("tab", { name: "Sends", exact: true })).toBeDisabled();
});

test("Inspector shows one segmented tab control", async ({ page }) => {
  await installTauriFixture(page, { tracks: layoutTracks });
  await page.goto("/");
  await page.locator(".track-header-title").getByText("Six effects", { exact: true }).click();
  const group = page.getByTestId("ci-track-panel").getByRole("tablist");
  const tabs = group.getByRole("tab");
  await expect(tabs).toHaveCount(4);
  const selected = group.getByRole("tab", { selected: true });
  const inactive = group.getByRole("tab", { selected: false });
  await expect(selected).not.toHaveCSS("background-color", await group.evaluate(node => getComputedStyle(node).backgroundColor));
  for (const tab of await tabs.all()) await expect(tab).toHaveCSS("border-width", "0px");
  for (const tab of await inactive.all()) await expect(tab).toHaveCSS("background-color", "rgba(0, 0, 0, 0)");
  expect(await group.evaluate(node => node.scrollWidth)).toBe(await group.evaluate(node => node.clientWidth));
  const tops = await tabs.evaluateAll(nodes => nodes.map(node => node.getBoundingClientRect().top));
  expect(new Set(tops).size).toBe(1);
  await selected.press("ArrowRight");
  await expect(group.getByRole("tab", { name: "Inserts", selected: true })).toBeFocused();
});

test("Inspector fields and rows have open sides instead of individual boxes", async ({ page }) => {
  const midi = makeTrack("keys", "Keys", 2, "midi");
  const bus = makeTrack("room", "Room", 0, "bus");
  await installTauriFixture(page, {
    tracks: [midi, bus],
    sends: [{ source: midi.track_id, destination: bus.track_id, gain: 0.5, enabled: true, pre_fader: false }],
  });
  await page.goto("/");
  await page.locator(".track-header-title").getByText("Keys", { exact: true }).click();
  const inspector = page.getByTestId("ci-track-panel");
  const name = inspector.getByTestId("ci-track-name");
  const unframed = "rgba(0, 0, 0, 0)";
  await expect.soft(name).toHaveCSS("border-color", unframed, { timeout: 750 });
  await expect.soft(name).toHaveCSS("background-color", unframed, { timeout: 750 });
  await name.click();
  await expect(name).toBeFocused();
  await expect(name).not.toHaveCSS("border-color", unframed);
  await name.press("Escape");
  await expect(inspector.locator(".ci-channel-control-wrap .ci-bend-range")).toHaveCount(0);
  await inspector.getByRole("tab", { name: "I/O" }).click();
  await expect.soft(inspector.locator(".ci-bend-range select")).toHaveCSS("border-width", "0px", { timeout: 750 });
  await expect.soft(inspector.locator(".ci-bend-range")).toHaveCSS("border-width", "0px", { timeout: 750 });
  await expect.soft(inspector.locator('[data-testid="ci-io-midi-section"]')).toHaveCSS("border-width", "1px 0px 0px", { timeout: 750 });
  await expect(inspector.locator(".ci-io-section > h4")).toHaveText(["Input", "MIDI", "Output"]);

  await inspector.getByRole("tab", { name: "Inserts" }).click();
  const inserts = inspector.locator(".plugin-insert-row");
  await expect(inserts).toHaveCount(2);
  for (const row of await inserts.all()) await expect.soft(row).toHaveCSS("border-width", "0px", { timeout: 750 });

  await inspector.getByRole("tab", { name: "Sends" }).click();
  await expect.soft(inspector.locator(".device-sends-panel")).toHaveCSS("border-width", "1px", { timeout: 750 });
  const send = inspector.locator(".device-send-item");
  await expect(send).toContainText("Room");
  await expect.soft(send).toHaveCSS("border-width", "0px", { timeout: 750 });

  await inspector.getByRole("tab", { name: "I/O" }).click();
  const routes = inspector.locator(".ci-output-route");
  await expect(routes).toHaveCount(3);
  await expect(routes).toHaveText([/Recording input/, /Pitch bend width/, /Destination/]);
  for (const row of await routes.all()) await expect.soft(row).toHaveCSS("border-width", "0px", { timeout: 750 });
  await expect.soft(inspector.locator('[data-testid="ci-io-output-section"]')).toHaveCSS("border-width", "1px 0px 0px", { timeout: 750 });
});

test("Mixer fader retains its full travel across dock resizes", async ({ page }) => {
  await installTauriFixture(page, { tracks: [layoutTracks[0]] });
  await page.addInitScript(() => localStorage.setItem("float-bottom-height", "280"));
  await page.goto("/");
  await page.getByRole("tab", { name: "Mixer", exact: true }).click();
  const fader = page.locator(".mixer-strips .fader-travel");
  const initialHeight = (await fader.boundingBox())!.height;
  const separator = page.locator(".resizer-bottom");
  await separator.focus();
  for (let index = 0; index < 50; index += 1) await separator.press("ArrowUp");
  expect(initialHeight).toBeGreaterThan(190);
  expect((await fader.boundingBox())!.height).toBe(initialHeight);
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
  await page.getByTestId("ci-track-panel").getByRole("tab", { name: "Inserts" }).click();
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


test("bus strip offers the same pan, fader and hover replacement hierarchy", async ({ page }) => {
  await installTauriFixture(page, { tracks: [makeTrack("verb", "Verb", 1, "bus")] });
  await page.goto("/");
  await page.getByRole("tab", { name: "Mixer", exact: true }).click();
  const strip = page.locator(".mixer-strips .channel-strip").first();
  await expect(strip.locator(".fader-travel")).toBeVisible();
  await expect(strip.locator(".track-channel-controls-compact input.knob")).toBeEnabled();
  const slot = strip.locator(".plugin-insert-row").first();
  await slot.hover();
  await expect(slot.locator(".plugin-insert-power")).toHaveCSS("opacity", "1");
  await slot.locator(".insert-replace").click();
  const picker = page.locator(".plugin-catalog-browser");
  await picker.getByText("Delay", { exact: true }).click();
  await picker.getByText("Stereo Delay", { exact: true }).click();
  await picker.getByRole("button", { name: "Stereo", exact: true }).click();
  await expect(picker).toHaveCount(0);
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
    expect((await row.boundingBox())!.height).toBe(21);
    await expect(row.locator(".dynamics-gr-meter")).toHaveCount(0);
  }
  await page.locator(".track-header-title").getByText("Dynamics", { exact: true }).click();
  await page.getByTestId("ci-track-panel").getByRole("tab", { name: "Inserts" }).click();
  const inspectorRows = page.locator(".ci-device-section .plugin-insert-row");
  await expect(inspectorRows).toHaveCount(4);
  for (const row of await inspectorRows.all()) expect((await row.boundingBox())!.height).toBe(21);
  await expect(page.locator(".ci-device-section .dynamics-gr-meter")).toHaveCount(0);
});

for (const viewport of [{ width: 1280, height: 800 }, { width: 1920, height: 1080 }]) {
  test(`default Mixer leaves room for arrangement at ${viewport.width}x${viewport.height}`, async ({ page }) => {
    await page.setViewportSize(viewport);
    await installTauriFixture(page, { tracks: layoutTracks });
    await page.goto("/");
    const dock = page.locator(".bottom-dock");
    await expect(dock).toBeVisible();
    expect((await dock.boundingBox())!.height).toBeLessThanOrEqual(viewport.height * 0.4);
    expect((await page.locator(".timeline-viewport").boundingBox())!.height).toBeGreaterThan(250);
    const strips = page.locator(".mixer-strips");
    if (viewport.height === 800) await expect.poll(() => strips.evaluate(el => el.scrollHeight > el.clientHeight)).toBe(true);
    await strips.evaluate(el => { el.scrollTop = el.scrollHeight; });
    await expect(strips.locator(".strip-name").first()).toBeInViewport();
  });
}

test("Mixer projects group output and restores Master for ungrouped tracks", async ({ page }) => {
  const group = makeTrack("bus", "My Group", 0, "bus");
  await installTauriFixture(page, { tracks: [layoutTracks[0], group, layoutTracks[4]], track_groups: [{ bus: "bus", members: ["zero"], collapsed: false }] });
  await page.goto("/");
  const cards = page.locator(".mixer-strips .channel-strip");
  await expect(cards.filter({ has: page.locator(".strip-name", { hasText: "Zero effects" }) }).locator(".mixer-output-row")).toContainText("My Group");
  await expect(cards.filter({ has: page.locator(".strip-name", { hasText: "My Group" }) }).locator(".mixer-output-row")).toContainText("Master");
});

test("ungrouped track output is Master", async ({ page }) => {
  await installTauriFixture(page, { tracks: [layoutTracks[0], layoutTracks[4]], track_groups: [] });
  await page.goto("/");
  await expect(page.locator(".mixer-strips .channel-strip").first().locator(".mixer-output-row")).toContainText("Master");
});

test("manual Mixer resize survives reload", async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 800 });
  await installTauriFixture(page, { tracks: layoutTracks });
  await page.goto("/");
  const separator = page.locator(".resizer-bottom");
  await separator.focus();
  await separator.press("ArrowUp");
  const stored = await page.evaluate(() => localStorage.getItem("float-bottom-height"));
  expect(Number(stored)).toBeGreaterThan(280);
  await page.reload();
  await expect.poll(() => page.evaluate(() => localStorage.getItem("float-bottom-height"))).toBe(stored);
  await expect.poll(async () => (await page.locator(".bottom-dock").boundingBox())!.height).toBe(Number(stored));
});

for (const viewport of [{ width: 1280, height: 800 }, { width: 1920, height: 1080 }]) {
  for (const theme of ["dark", "light"] as const) {
    test(`default Mixer scale labels do not overlap at ${viewport.width}x${viewport.height} ${theme}`, async ({ page }, testInfo) => {
      await page.setViewportSize(viewport);
      await page.emulateMedia({ colorScheme: theme });
      await installTauriFixture(page, { tracks: [layoutTracks[0], layoutTracks[4]] });
      await page.goto("/");
      await page.locator("#bottom-tab-mixer").click();
      await expect(page.locator("html")).toHaveAttribute("data-theme", theme);
      const strips = page.locator(".mixer-strips");
      const card = strips.locator(".channel-strip").first();
      await expect(card.locator(".fader-travel")).toBeVisible();
      await page.screenshot({ path: testInfo.outputPath("mixer.png") });
      const geometry = await card.evaluate(card => {
        const labels = Array.from(card.querySelectorAll<HTMLElement>(".fader-scale i"))
          .filter(el => getComputedStyle(el).display !== "none")
          .map(el => ({ text: el.textContent, top: el.getBoundingClientRect().top, bottom: el.getBoundingClientRect().bottom }))
          .sort((a, b) => a.top - b.top);
        const control = card.querySelector(".fader-control")!.getBoundingClientRect();
        const dock = card.closest(".bottom-dock")!.getBoundingClientRect();
        const strip = card.closest(".mixer-strips")!;
        return { labels, controlHeight: control.height, dockHeight: dock.height, clientHeight: strip.clientHeight, scrollHeight: strip.scrollHeight };
      });
      await testInfo.attach("mixer-geometry", { body: JSON.stringify({ viewport, theme, geometry }, null, 2), contentType: "application/json" });
      expect(geometry.labels.map(label => label.text)).toEqual(["+6", "+3", "0", "-3", "-6", "-10", "-15", "-20", "-30", "-40", "−∞"]);
      expect(geometry.dockHeight).toBeLessThanOrEqual(viewport.height * 0.4);
      expect(geometry.scrollHeight).toBeGreaterThan(geometry.clientHeight);
      expect(geometry.controlHeight).toBe(243);
      for (let i = 1; i < geometry.labels.length; i++) {
        expect(geometry.labels[i].top, JSON.stringify(geometry.labels)).toBeGreaterThanOrEqual(geometry.labels[i - 1].bottom);
      }
      const travel = card.locator(".fader-travel");
      const before = await travel.getAttribute("aria-valuenow");
      await strips.evaluate(el => { el.scrollTop = el.scrollHeight; });
      const box = (await travel.boundingBox())!;
      await page.mouse.move(box.x + box.width / 2, box.y + box.height - 2);
      await page.mouse.down();
      await expect.poll(() => travel.getAttribute("aria-valuenow")).not.toBe(before);
      await page.mouse.up();
    });
  }
}

test("Mixer channel strips keep a constant width regardless of track count", async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 900 });
  const measuredWidths: number[][] = [];
  for (const trackCount of [1, 4, 10]) {
    const tracks = [
      ...Array.from({ length: trackCount }, (_, index) => makeTrack(`t-${index}`, `Track ${index + 1}`, 0)),
      makeTrack("master", "Master", 0, "master"),
    ];
    await installTauriFixture(page, { tracks });
    await page.goto("/");
    await page.getByRole("tab", { name: "Mixer", exact: true }).click();
    const cards = page.locator(".mixer-strips .channel-strip");
    await expect(cards).toHaveCount(trackCount + 1);
    const widths = await cards.evaluateAll(nodes => nodes.map(node => Math.round(node.getBoundingClientRect().width)));
    expect(new Set(widths).size, `trackCount=${trackCount}: ${JSON.stringify(widths)}`).toBe(1);
    measuredWidths.push(widths);
  }
  expect(measuredWidths[0][0]).toBe(98);
  expect(measuredWidths[1][0]).toBe(measuredWidths[0][0]);
  expect(measuredWidths[2][0]).toBe(measuredWidths[0][0]);
});
