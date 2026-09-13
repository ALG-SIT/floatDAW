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
  await page.getByRole("tab", { name: "Device Chain" }).click();
  const clip = page.locator('[data-clip-id="clip-Bass"]').first();
  const bounds = await clip.boundingBox();
  await page.mouse.click(bounds!.x + 40, bounds!.y + 15);
  await page.getByRole("button", { name: "+ Add Effect", exact: true }).click();
  await page.getByRole("button", { name: /^Chorus Widen/ }).click();
  await expect(page.locator(".real-device-chain")).toContainText("Chorus");
  await page.locator(".track-header-title").getByText("Arpeggio", { exact: true }).click();
  await expect(page.locator(".real-device-chain")).not.toContainText("Chorus");
  const selectedBounds = await clip.boundingBox();
  await page.mouse.click(selectedBounds!.x + 40, selectedBounds!.y + 15);
  await page.getByRole("tab", { name: "Piano Roll" }).click();
  await page.setViewportSize({ width: 1280, height: 720 });
  await expect.poll(async () => {
    const lane = await page.locator(".piano-cc-pb-lane").boundingBox();
    const footer = await page.locator(".status-bar").boundingBox();
    return lane!.y + lane!.height <= footer!.y;
  }).toBe(true);
  // Viewport resizing also updates the dock allocation on the next React turn.
  await expect.poll(async () => (await page.locator(".piano-roll-workspace").boundingBox())?.height ?? 0).toBeGreaterThan(100);
});

test("an unset loop offers an actionable instruction and audio history is visible", async ({ page }) => {
  await installTauriFixture(page, { tracks: [track("Bass")], backend: {
    state: "running", detail: "fixture", events: ["Xrun: callback exceeded budget"],
    sr_mode: { is_resampled: false, device_sr: 48000, project_sr: 48000 },
  } });
  await page.goto("/");
  await page.locator(".transport-options summary").click();
  await page.getByRole("button", { name: "Toggle Loop", exact: true }).click();
  await expect(page.getByText("Drag across the timeline ruler to set a loop range, then enable Loop.", { exact: true })).toBeVisible();
  await page.locator(".audio-event-history summary").click();
  await expect(page.locator(".audio-event-history")).toContainText("Xrun: callback exceeded budget");
  await expect(page.locator(".status-bar")).toContainText("No media warnings");
});
