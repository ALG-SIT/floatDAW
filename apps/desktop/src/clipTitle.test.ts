import { describe, expect, it } from "vitest";
import { clipBodyColor, clipTitleColors, contrast } from "./clipTitle";
import { TRACK_COLORS } from "./components/trackColors";
import { timelinePalette } from "./timelinePalette";

const parseRgb = (css: string) => {
  const [r, g, b] = css.match(/[\d.]+/g)!.map(Number);
  return [r / 255, g / 255, b / 255] as const;
};
const states = [[false, false], [true, false], [false, true], [true, true]] as const;
const colors = [...TRACK_COLORS, "#ffff00", "#0088ff", "#ffffff", "#000000", "#767676"];
const black = [0, 0, 0] as const;
const white = [1, 1, 1] as const;

describe("clipTitleColors", () => {
  it("keeps the rendered light title above 5:1 after the muted region filter", () => {
    const body = clipBodyColor("#91a38a", timelinePalette("light"), true, false);
    const { color } = clipTitleColors("#8d9fba", body, "light", true);
    const [r, g, b] = parseRgb(color);
    const gray = 0.213 * r + 0.715 * g + 0.072 * b;
    const filtered = (value: number) => Math.round((0.4 * value + 0.6 * gray) * 255) / 255;
    expect(contrast(body, [filtered(r), filtered(g), filtered(b)])).toBeGreaterThanOrEqual(5);
  });

  for (const theme of ["light", "dark"] as const) {
    const palette = timelinePalette(theme);

    it(`draws no title band for any track colour or clip state in ${theme}`, () => {
      for (const hex of TRACK_COLORS) {
        for (const [selected, muted] of states) {
          const body = clipBodyColor(hex, palette, selected, muted);
          expect(clipTitleColors(hex, body, theme).background, `${hex}, selected=${selected}, muted=${muted}`).toBe("transparent");
        }
      }
    });

    it(`keeps titles legible over palette and custom region colours in ${theme}`, () => {
      for (const hex of colors) {
        for (const [selected, muted] of states) {
          const body = clipBodyColor(hex, palette, selected, muted);
          const { color, WebkitTextStrokeColor } = clipTitleColors(hex, body, theme);
          const label = `${hex}, selected=${selected}, muted=${muted}`;
          const pixelBody = parseRgb(`rgb(${body.map(channel => Math.round(channel * 255)).join(", ")})`);
          if (Math.max(contrast(black, body), contrast(white, body)) >= 5 &&
              Math.max(contrast(black, pixelBody), contrast(white, pixelBody)) >= 5) {
            expect(WebkitTextStrokeColor, label).toBeUndefined();
            expect(contrast(body, parseRgb(color)), label).toBeGreaterThanOrEqual(5);
            expect(contrast(pixelBody, parseRgb(color)), label).toBeGreaterThanOrEqual(5);
          } else {
            expect(WebkitTextStrokeColor, label).toBeDefined();
            expect(contrast(parseRgb(WebkitTextStrokeColor!), parseRgb(color)), label).toBeGreaterThanOrEqual(5);
          }
        }
      }
    });

    it(`keeps the track hue in the title text in ${theme}`, () => {
      const hex = "#7ba5a1";
      const body = clipBodyColor(hex, palette, false, false);
      const [r, g, b] = parseRgb(clipTitleColors(hex, body, theme).color);
      // Teal stays teal instead of falling back to neutral black or white.
      expect(g).toBeGreaterThan(r + 0.02);
      expect(b).toBeGreaterThan(r + 0.02);
    });
  }
});
