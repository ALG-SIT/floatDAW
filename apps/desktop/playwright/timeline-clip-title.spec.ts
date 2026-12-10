import { expect, test } from "@playwright/test";
import { installTauriFixture } from "./tauriFixture";
import type { TrackDetail } from "../src/types";

test.use({ viewport: { width: 1440, height: 900 }, launchOptions: { args: ["--use-angle=swiftshader", "--enable-unsafe-swiftshader"] } });

const tracks: TrackDetail[] = ["warm", "cool", "mid", "clip-muted"].map((id, index) => ({
  track_id: id, name: id, kind: index === 0 ? "audio" : "midi",
  gain_db: 0, pan: 0, mute: id === "cool", solo: false,
  effects: [], plugin_health: [], automation: [],
  clips: [{
    clip_id: id, color: id === "mid" ? "#c48872" : id === "clip-muted" ? "#000000" : "#ffffff", gain_db: 0,
    muted: id === "clip-muted",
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

    const clipMuted = page.locator('[data-clip-id="clip-muted"]');
    await expect(clipMuted).toHaveClass(/\bmuted\b/);
    const mid = page.locator('[data-clip-id="mid"]');
    const contrast = (a: number[], b: number[]) =>
      (Math.max(luminance(a), luminance(b)) + 0.05) / (Math.min(luminance(a), luminance(b)) + 0.05);

    const checkTitle = async (region: typeof audio, expectedBody: number[], outlined = false) => {
      const title = region.locator(".timeline-region-title");
      await expect(title).toHaveCSS("background-color", "rgba(0, 0, 0, 0)");
      const { text, stroke, width } = await title.locator("strong").evaluate(node => {
        const style = getComputedStyle(node);
        const rgb = (value: string) => (value.match(/[\d.]+/g) ?? []).slice(0, 3).map(Number);
        return { text: rgb(style.color), stroke: rgb(style.webkitTextStrokeColor), width: style.webkitTextStrokeWidth };
      });
      const box = (await title.boundingBox())!;
      // Read the real WebGL body away from the name, outline and content badge.
      const sampleBody = async () => {
        const shot = await page.screenshot({ clip: { x: box.x + 120, y: box.y + box.height / 2, width: 1, height: 1 } });
        return page.evaluate(async (data) => {
          const img = new Image(); img.src = `data:image/png;base64,${data}`; await img.decode();
          const ctx = document.createElement("canvas").getContext("2d")!;
          ctx.drawImage(img, 0, 0);
          return Array.from(ctx.getImageData(0, 0, 1, 1).data.slice(0, 3));
        }, shot.toString("base64"));
      };
      await expect.poll(sampleBody).toEqual(expectedBody);
      if (outlined) {
        expect(width).toBe("2px");
        expect(Math.max(contrast([255, 255, 255], expectedBody), contrast([0, 0, 0], expectedBody))).toBeLessThan(5);
        expect(contrast(text, stroke)).toBeGreaterThanOrEqual(5);
      } else {
        expect(width).toBe("0px");
        expect(contrast(text, expectedBody)).toBeGreaterThanOrEqual(5);
      }
    };

    const dark = theme === "dark";
    await checkTitle(audio, dark ? [199, 199, 199] : [255, 255, 255]);
    await checkTitle(midi, dark ? [74, 71, 66] : [199, 196, 189]);
    // Muting just the clip changes the DOM border, not the current WebGL body.
    await checkTitle(clipMuted, dark ? [15, 15, 15] : [89, 89, 89]);
    const midBox = (await mid.boundingBox())!;
    await page.mouse.click(midBox.x + 30, midBox.y + 30);
    await expect(mid).toHaveClass(/\bselected\b/);
    await checkTitle(mid, dark ? [153, 106, 89] : [196, 136, 114], dark);
  });
}
