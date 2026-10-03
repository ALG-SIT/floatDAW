import { expect, test } from "@playwright/test";
import { installTauriFixture } from "./tauriFixture";
import type { TrackDetail } from "../src/types";

test.use({ viewport: { width: 1280, height: 800 }, launchOptions: { args: ["--use-angle=swiftshader", "--enable-unsafe-swiftshader"] } });

const track: TrackDetail = {
  track_id: "piano", kind: "midi", name: "Piano", gain_db: 0, pan: 0, mute: false, solo: false,
  effects: [], plugin_health: [], automation: [], clips: [{
    clip_id: "notes", placement: { type: "musical", start: 0 }, extent: { type: "musical", len: 15_360_000 },
    content: { type: "midi", value: { notes: [], events: [], local_start: 0, local_len: 15_360_000 } },
    fades: { fade_in: null, fade_out: null }, gain_db: 0,
  }],
};

async function selectClip(page: import("@playwright/test").Page) {
  const clip = await page.locator('[data-clip-id="notes"]').boundingBox();
  await page.mouse.click(clip!.x + 30, clip!.y + 12);
}

test("lower editor stays compact, collapses from its own keyboard focus and restores its size", async ({ page }) => {
  await installTauriFixture(page, { tracks: [track] });
  await page.goto("/");
  await selectClip(page);
  await page.getByRole("tab", { name: "Piano Roll", exact: true }).click();
  await expect.poll(async () => (await page.locator(".bottom-dock").boundingBox())?.height).toBe(280);
  expect((await page.locator(".timeline-section").boundingBox())!.height).toBeGreaterThan(200);
  await page.locator(".piano-roll-workspace").focus();
  await page.keyboard.press("Control+j");
  await expect(page.locator(".dock-content")).toBeHidden();
  await expect(page.getByRole("button", { name: "Show editor", exact: true })).toBeFocused();
  await page.keyboard.press("Control+j");
  await expect(page.locator(".dock-content")).toBeVisible();
  expect((await page.locator(".bottom-dock").boundingBox())!.height).toBe(280);
  await page.setViewportSize({ width: 1280, height: 720 });
  expect((await page.locator(".piano-roll-workspace").boundingBox())!.height).toBeGreaterThan(100);
  await page.screenshot({ path: "../../tmp/ux-review/after-midi.png" });
});

test("toolbar icons retain localized names without forcing a second toolbar row", async ({ page }) => {
  await installTauriFixture(page, { tracks: [track] });
  await page.goto("/");
  for (const name of ["Save", "Import WAV", "Save as Template…", "Settings", "Export WAV"]) {
    const button = page.locator(".workspace-toolbar").getByRole("button", { name, exact: true });
    await expect(button).toBeVisible();
    await expect(button.locator("svg")).toBeVisible();
  }
  expect((await page.locator(".workspace-toolbar").boundingBox())!.height).toBeLessThan(65);
  await page.setViewportSize({ width: 960, height: 720 });
  expect((await page.locator(".workspace-toolbar").boundingBox())!.height).toBeLessThan(65);
});

test("expression lanes start collapsed, restore horizontal alignment and give space back to notes", async ({ page }) => {
  await installTauriFixture(page, { tracks: [track] });
  await page.goto("/");
  await selectClip(page);
  await page.getByRole("tab", { name: "Piano Roll", exact: true }).click();
  const workspace = page.locator(".piano-roll-workspace");
  const velocity = page.getByRole("button", { name: "Velocity", exact: true });
  const controllers = page.getByRole("button", { name: "CC / Pitch Bend", exact: true });
  await expect(velocity).toHaveAttribute("aria-expanded", "false");
  await expect(controllers).toHaveAttribute("aria-expanded", "false");
  await expect(page.locator(".piano-velocity-lane")).toBeHidden();
  await expect(page.locator(".piano-cc-pb-lane")).toBeHidden();
  const height = (await workspace.boundingBox())!.height;
  await workspace.evaluate(node => { node.scrollLeft = 400; });
  await velocity.click();
  await controllers.click();
  await expect(page.locator(".piano-velocity-lane")).toBeVisible();
  await expect(page.locator(".piano-cc-pb-lane")).toBeVisible();
  expect(height - (await workspace.boundingBox())!.height).toBeGreaterThanOrEqual(90);
  const scrolls = await page.evaluate(() => [".piano-roll-workspace", ".velocity-timeline-wrapper", ".cc-timeline-wrapper"].map(selector => document.querySelector(selector)!.scrollLeft));
  expect(scrolls).toEqual([400, 400, 400]);
  await velocity.click();
  await controllers.click();
  expect((await workspace.boundingBox())!.height).toBe(height);
  expect((await page.locator(".bottom-dock").boundingBox())!.height).toBe(280);
  await expect(controllers).toBeFocused();
  await page.screenshot({ path: "../../tmp/ux-review/after-midi-collapsed.png" });
});

test("meters keep reading stopped output and decay after silence", async ({ page }) => {
  await installTauriFixture(page, { tracks: [track] });
  await page.addInitScript(() => {
    const internals = window.__TAURI_INTERNALS__!;
    const invoke = internals.invoke;
    let reads = 0;
    internals.invoke = async (command, args) => {
      if (command === "query_track_meters") return [{ track_id: "piano", peak_l: ++reads <= 2 ? 0.8 : 0, peak_r: reads <= 2 ? 0.8 : 0 }];
      if (command === "test_meter_reads") return reads;
      return invoke(command, args);
    };
  });
  await page.goto("/");
  const meter = page.locator(".track-header .peak-meter");
  await expect(meter).toBeVisible();
  await expect.poll(() => page.evaluate(async () => Number(await window.__TAURI_INTERNALS__!.invoke("test_meter_reads")))).toBeGreaterThan(4);
  await expect(meter.locator("i").first()).toHaveCSS("width", "0px");
  await expect.poll(() => meter.locator(".peak-meter-hold").evaluate(node => (node as HTMLElement).style.left)).toBe("0%");
});

test("plugin picker preserves card positions and stays open when its catalog scrolls", async ({ page }) => {
  const effects = ["float.synth", "float.chorus"].map((id, index) => ({ id: `fx-${index}`, stable_slot_id: `fx-${index}`, plugin_id: { backend: "built_in" as const, id }, enabled: true, params: index === 1 ? { rate_hz: 1, depth_ms: 6, voices: 3, mix: 0.4, feedback: 0.1, phase: 0 } : {}, state_ref: null, latency_samples: 0 }));
  await installTauriFixture(page, { tracks: [{ ...track, effects }] });
  await page.goto("/");
  await selectClip(page);
  await page.getByRole("tab", { name: "Device Chain", exact: true }).click();
  // Bring the trailing trigger into view before measuring; scrolling to reach it
  // is distinct from layout moving when the picker opens.
  await page.getByRole("button", { name: "+ Add Effect", exact: true }).scrollIntoViewIfNeeded();
  const card = page.locator(".rack-device").first();
  const before = await card.boundingBox();
  const content = page.locator(".dock-content");
  expect(await content.evaluate(node => node.scrollHeight - node.clientHeight)).toBeLessThan(2);
  // All ordinary synth parameters are visible together without vertical card scrolling.
  for (const device of await page.locator(".rack-device").all()) {
    expect(await device.evaluate(node => node.scrollHeight - node.clientHeight)).toBeLessThan(2);
  }
  await page.getByRole("button", { name: "+ Add Effect", exact: true }).click();
  const picker = page.locator(".plugin-ux-picker");
  await expect(picker).toBeVisible();
  expect(await card.boundingBox()).toEqual(before);
  expect(await picker.evaluate(node => node.scrollHeight > node.clientHeight)).toBe(true);
  await picker.evaluate(node => { node.scrollTop = 50; });
  await expect(picker).toBeVisible();
  await picker.locator("input").press("Escape");
  await expect(picker).toBeHidden();
  await expect(page.getByRole("button", { name: "+ Add Effect", exact: true })).toBeFocused();
  await page.getByRole("button", { name: "+ Add Effect", exact: true }).click();
  await picker.locator("input").press("Control+j");
  await expect(picker).toBeHidden();
  await expect(page.getByRole("button", { name: "Show editor", exact: true })).toBeFocused();
  await page.getByRole("button", { name: "Show editor", exact: true }).click();
  await expect(picker).toBeHidden();
  await page.getByRole("button", { name: "+ Add Effect", exact: true }).click();
  await page.locator(".workspace-toolbar").getByRole("button", { name: "Save", exact: true }).focus();
  await expect(picker).toBeHidden();
  await page.screenshot({ path: "../../tmp/ux-review/after-devices.png" });
});

test("region wheel scrolls lower tracks, scrollbar fades and native horizontal navigation works", async ({ page }) => {
  await installTauriFixture(page, { tracks: Array.from({ length: 12 }, (_, index) => ({ ...track, track_id: `track-${index}`, name: `Track ${index}`, clips: track.clips.map(clip => ({ ...clip, clip_id: `clip-${index}` })) })) });
  await page.goto("/");
  const viewport = page.locator(".timeline-viewport");
  const region = (await page.locator('[data-clip-id="clip-0"]').boundingBox())!;
  await page.mouse.move(region.x + 100, region.y + 20);
  await page.mouse.wheel(0, 400);
  await expect.poll(() => viewport.evaluate(node => node.scrollTop)).toBeGreaterThan(100);
  await expect(viewport).toHaveClass(/scroll-active/);
  await expect(viewport).not.toHaveClass(/scroll-active/);
  expect(await viewport.evaluate(node => getComputedStyle(node).scrollbarColor)).toBe("rgba(0, 0, 0, 0) rgba(0, 0, 0, 0)");
  await page.locator(".timeline-toolbar").getByRole("button", { name: "Zoom in", exact: true }).click();
  const bar = page.getByRole("scrollbar", { name: "Horizontal timeline scroll", exact: true });
  await bar.focus();
  await bar.press("End");
  await expect.poll(async () => Number(await bar.getAttribute("aria-valuenow"))).toBeGreaterThan(0);
  await bar.press("Home");
  await expect(bar).toHaveAttribute("aria-valuenow", "0");
  await page.screenshot({ path: "../../tmp/ux-review/after-scroll.png" });
});

test("timeline context menu stays inside the window at the lower right and dismisses with Escape", async ({ page }) => {
  await installTauriFixture(page, { tracks: [track] });
  await page.goto("/");
  const bounds = (await page.locator('[data-clip-id="notes"]').boundingBox())!;
  await page.mouse.click(bounds.x + bounds.width - 10, bounds.y + bounds.height - 5, { button: "right" });
  const menu = page.locator(".timeline-context-menu");
  await expect(menu).toBeVisible();
  const box = (await menu.boundingBox())!;
  expect(box.x + box.width).toBeLessThanOrEqual(1272);
  expect(box.y + box.height).toBeLessThanOrEqual(792);
  expect(await menu.evaluate(node => node.parentElement === document.body)).toBe(true);
  await menu.locator("button").first().press("Escape");
  await expect(menu).toBeHidden();
});

test("mixer gain, pan, mute and inserts fit the compact dock and routing stays optional", async ({ page }) => {
  const effects = Array.from({ length: 6 }, (_, index) => ({ id: `mix-fx-${index}`, stable_slot_id: `mix-fx-${index}`, plugin_id: { backend: "built_in" as const, id: "float.chorus" }, enabled: true, params: {}, state_ref: null, latency_samples: 0 }));
  await installTauriFixture(page, { tracks: [{ ...track, effects }, { ...track, track_id: "master", name: "Master", kind: "master", clips: [] }] });
  await page.goto("/");
  await page.getByRole("tab", { name: "Mixer", exact: true }).click();
  const strips = page.locator(".mixer-strips");
  expect(await strips.evaluate(node => node.scrollHeight - node.clientHeight)).toBeLessThan(2);
  const bounds = (await strips.boundingBox())!;
  for (const control of await strips.locator(".channel-fader, .channel-buttons").all()) {
    const box = (await control.boundingBox())!;
    expect(box.y + box.height).toBeLessThanOrEqual(bounds.y + bounds.height + 1);
  }
  await expect(page.locator(".mixer-routing")).not.toHaveAttribute("open", "");
  expect(await page.locator(".mixer-routing .mixer-sends").boundingBox()).toBeNull();
  await page.screenshot({ path: "../../tmp/ux-review/after-mixer.png" });
  await page.locator(".mixer-routing summary").click();
  await expect(page.locator(".mixer-routing .mixer-sends")).toBeVisible();
  await page.locator(".mixer-routing summary").click();
  await expect(page.locator(".mixer-routing .mixer-sends")).toBeHidden();
});
