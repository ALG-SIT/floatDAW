import { expect, test } from "@playwright/test";
import { installTauriFixture } from "./tauriFixture";
import type { TrackDetail } from "../src/types";

test.use({ launchOptions: { args: ["--use-angle=swiftshader", "--enable-unsafe-swiftshader"] } });

const tracks: TrackDetail[] = ["warm", "cool"].map((id, index) => ({
  track_id: id, name: id, kind: index === 0 ? "audio" : "midi",
  gain_db: 0, pan: 0, mute: index === 1, solo: false,
  effects: [], plugin_health: [], automation: [],
  clips: [{
    clip_id: id, color: "#ffffff", gain_db: 0,
    placement: { type: "musical", start: 0 }, extent: { type: "musical", len: 15_360_000 },
    fades: { fade_in: null, fade_out: null },
    content: index === 0
      ? { type: "audio", value: { media_id: "test-media", source_start: 0, source_len: 384_000, stretch: { type: "none" } } }
      : { type: "midi", value: { local_start: 0, local_len: 15_360_000, notes: [] } },
  }],
}));

function luminance(rgb: number[]): number {
  const [r, g, b] = rgb.map((channel) => {
    const value = channel / 255;
    return value <= 0.04045 ? value / 12.92 : ((value + 0.055) / 1.055) ** 2.4;
  });
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
}

for (const theme of ["light", "dark"] as const) {
  test(`clip titles follow the track hue and stay legible in ${theme}`, async ({ page }) => {
    await page.emulateMedia({ colorScheme: theme });
    await page.addInitScript(() => localStorage.setItem("float_track_colors", JSON.stringify({ warm: "#ffff00", cool: "#0088ff" })));
    await installTauriFixture(page, { tracks });
    await page.goto("/");
    await expect(page.locator("html")).toHaveAttribute("data-theme", theme);
    const audio = page.locator('[data-clip-id="warm"]');
    const midi = page.locator('[data-clip-id="cool"]');
    await expect(audio.locator("strong")).toHaveText("warm");
    const box = (await audio.boundingBox())!;
    await page.mouse.click(box.x + 30, box.y + 30);
    await expect(audio).toHaveClass(/\bselected\b/);
    await expect(midi).toHaveClass(/\bmuted\b/);

    await page.waitForTimeout(300);
    for (const [region, dominantChannel] of [[audio, 0], [midi, 2]] as const) {
      const band = region.locator(".timeline-region-title");
      const { tint, text } = await band.evaluate((node) => {
        const ctx = document.createElement("canvas").getContext("2d")!;
        const sample = () => Array.from(ctx.getImageData(0, 0, 1, 1).data);
        ctx.fillStyle = getComputedStyle(node).backgroundColor;
        ctx.fillRect(0, 0, 1, 1);
        const tint = sample();
        ctx.clearRect(0, 0, 1, 1);
        ctx.fillStyle = getComputedStyle(node.querySelector("strong")!).color;
        ctx.fillRect(0, 0, 1, 1);
        return { tint, text: sample().slice(0, 3) };
      });
      // Translucent and derived from the track hue.
      expect(tint[3]).toBeGreaterThan(0);
      expect(tint[3]).toBeLessThan(255);
      expect(tint[dominantChannel]).toBeGreaterThan(tint[2 - dominantChannel] + 10);
      // Measure the real composited band pixel (band over the WebGL clip body) away from the text.
      const box = (await band.boundingBox())!;
      const shot = await page.screenshot({ clip: { x: box.x + 120, y: box.y + box.height / 2, width: 1, height: 1 } });
      const composite = await page.evaluate(async (data) => {
        const img = new Image(); img.src = `data:image/png;base64,${data}`; await img.decode();
        const ctx = document.createElement("canvas").getContext("2d")!;
        ctx.drawImage(img, 0, 0);
        return Array.from(ctx.getImageData(0, 0, 1, 1).data.slice(0, 3));
      }, shot.toString("base64"));
      expect((Math.max(luminance(text), luminance(composite)) + 0.05) / (Math.min(luminance(text), luminance(composite)) + 0.05)).toBeGreaterThanOrEqual(4.5);
    }
  });
}
