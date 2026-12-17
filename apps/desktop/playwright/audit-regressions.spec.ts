import { expect, test } from "@playwright/test";
import { installTauriFixture } from "./tauriFixture";
import type { TrackDetail } from "../src/types";

test.use({ viewport: { width: 1440, height: 900 }, launchOptions: { args: ["--use-gl=angle", "--use-angle=swiftshader", "--enable-unsafe-swiftshader"] } });

const track = (id: string): TrackDetail => ({
  track_id: id, kind: "midi", name: id, gain_db: 0, pan: 0, mute: false, solo: false,
  effects: [], plugin_health: [], automation: [], clips: [{
    clip_id: `clip-${id}`, placement: { type: "musical", start: 0 }, extent: { type: "musical", len: 15360000 },
    content: { type: "midi", value: { notes: [], events: [], local_start: 0, local_len: 15360000 } },
    fades: { fade_in: null, fade_out: null }, gain_db: 0,
  }],
});

test("clip selection changes the effect target and the piano roll fits a small window", async ({ page }) => {
  await installTauriFixture(page, { tracks: [track("Arpeggio"), track("Bass")] });
  await page.goto("/");
  await page.locator(".track-header-title").getByText("Arpeggio", { exact: true }).click();
  const clip = page.locator('[data-clip-id="clip-Bass"]').first();
  const bounds = await clip.boundingBox();
  await page.mouse.click(bounds!.x + 40, bounds!.y + 15);
  const inspectorChain = page.locator(".ci-device-section");
  await expect(page.getByTestId("ci-track-name")).toHaveValue("Bass");
  await expect(page.getByTestId("ci-clip-summary")).toContainText("Notes");
  await page.getByTestId("ci-track-panel").getByRole("tab", { name: "Inserts" }).click();
  await inspectorChain.getByRole("button", { name: "+ Add Effect", exact: true }).click();
  await page.getByRole("dialog", { name: "Effect browser" }).getByRole("textbox").fill("Chorus");
  await page.getByRole("dialog", { name: "Effect browser" }).getByRole("button", { name: /^Chorus\b/ }).click();
  await page.getByRole("dialog", { name: "Effect browser" }).getByRole("button", { name: "Stereo", exact: true }).click();
  await expect(inspectorChain).toContainText("Chorus");
  await page.locator(".track-header-title").getByText("Arpeggio", { exact: true }).click();
  await expect(page.locator(".ci-device-section")).not.toContainText("Chorus");
  const selectedBounds = await clip.boundingBox();
  await page.mouse.click(selectedBounds!.x + 40, selectedBounds!.y + 15);
  await page.getByRole("tab", { name: "Piano Roll" }).click();
  await page.getByRole("button", { name: "CC / Pitch Bend", exact: true }).click();
  await page.setViewportSize({ width: 1280, height: 720 });
  await expect.poll(async () => {
    const lane = await page.locator(".piano-cc-pb-lane").boundingBox();
    const footer = await page.locator(".status-bar").boundingBox();
    return lane!.y + lane!.height <= footer!.y;
  }).toBe(true);
  // Viewport resizing also updates the dock allocation on the next React turn.
  await expect.poll(async () => (await page.locator(".piano-roll-workspace").boundingBox())?.height ?? 0).toBeGreaterThan(100);
});

test("piano toolbar Delete and Cmd+D cannot route to timeline clip commands", async ({ page }) => {
  await installTauriFixture(page, { tracks: [track("Piano")] });
  await page.addInitScript(() => {
    const internals = window.__TAURI_INTERNALS__!;
    const invoke = internals.invoke;
    const calls: unknown[] = [];
    internals.invoke = async (command, args) => {
      if (command === "apply_batch") calls.push(args?.batch);
      if (command === "test_apply_batches") return calls;
      return invoke(command, args);
    };
  });
  await page.goto("/");
  await page.locator(".track-header-title").getByText("Piano", { exact: true }).click();
  const clip = page.locator('[data-clip-id="clip-Piano"]').first();
  const bounds = await clip.boundingBox();
  await page.mouse.click(bounds!.x + 30, bounds!.y + 14);
  await page.getByRole("tab", { name: "Piano Roll" }).click();
  // Focus a piano toolbar control (the old Snap toggle now lives in the grid select).
  await page.locator(".piano-roll-toolbar").getByRole("button", { name: "Select", exact: true }).click();
  await page.keyboard.press("Delete");
  await page.keyboard.press("Control+d");
  expect(await page.evaluate(() => window.__TAURI_INTERNALS__!.invoke("test_apply_batches"))).toEqual([]);
});

test("an unset loop offers an actionable instruction without showing a plug-in health alert", async ({ page }) => {
  await installTauriFixture(page, { tracks: [track("Bass")], backend: {
    state: "running", detail: "fixture", events: ["Xrun: callback exceeded budget"],
    sr_mode: { is_resampled: false, device_sr: 48000, project_sr: 48000 },
  } });
  await page.goto("/");
  await page.getByRole("button", { name: "Toggle Loop", exact: true }).click();
  await expect(page.getByText("Shift-drag across the timeline ruler to set a loop range, then enable Loop.", { exact: true })).toBeVisible();
  await expect(page.locator(".plugin-health-attention")).toHaveCount(0);
  await expect(page.locator(".status-bar")).not.toContainText("No media warnings");
  await expect(page.locator(".audio-backend-status")).toHaveCount(0);
});
