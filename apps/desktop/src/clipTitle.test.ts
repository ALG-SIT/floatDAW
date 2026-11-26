import { describe, expect, it } from "vitest";
import { CLIP_TITLE_ALPHA, clipBodyColor, clipTitleColors, contrast } from "./clipTitle";
import { TRACK_COLORS } from "./components/trackColors";
import { timelinePalette } from "./timelinePalette";

const parse = (css: string) => css.match(/[\d.]+/g)!.map(Number);

describe("clipTitleColors", () => {
  const colors = [...TRACK_COLORS, "#ffff00", "#0088ff", "#00ff00", "#ff0000", "#ffffff", "#000000", "#808080"];
  for (const theme of ["light", "dark"] as const) {
    const palette = timelinePalette(theme);
    it(`keeps AA contrast over the real clip body for every track colour in ${theme}`, () => {
      for (const hex of colors) {
        for (const [selected, muted] of [[false, false], [true, false], [false, true]] as const) {
          const body = clipBodyColor(hex, palette, selected, muted);
          const { background, color } = clipTitleColors(hex, body);
          const [r, g, b, a] = parse(background);
          expect(a).toBe(CLIP_TITLE_ALPHA);
          const band = [r / 255, g / 255, b / 255] as const;
          const composite = [0, 1, 2].map(i => body[i] + (band[i] - body[i]) * a) as [number, number, number];
          const [tr, tg, tb] = parse(color);
          expect(contrast(composite, [tr / 255, tg / 255, tb / 255])).toBeGreaterThanOrEqual(4.5);
        }
      }
    });
  }

  it("keeps the track hue for the default palette", () => {
    const body = clipBodyColor("#7ba5a1", timelinePalette("light"), false, false);
    const [r, g, b] = parse(clipTitleColors("#7ba5a1", body).background);
    // Teal stays teal: green and blue above red, not a neutral grey.
    expect(g).toBeGreaterThan(r + 10);
    expect(b).toBeGreaterThan(r + 10);
  });
});
