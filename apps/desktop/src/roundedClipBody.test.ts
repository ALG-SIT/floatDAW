import { describe, expect, it } from "vitest";
import { roundedRectStrips } from "./WebGL2Renderer";

describe("roundedRectStrips", () => {
  it("keeps every corner pixel outside the rounded radius empty", () => {
    const r = 12;
    const strips = roundedRectStrips(0, 0, 100, 60, r);
    const covered = (px: number, py: number) => strips.some(s => px + 0.5 >= s.x && px + 0.5 <= s.x + s.w && py + 0.5 >= s.y && py + 0.5 <= s.y + s.h);
    // The very corner pixels are outside the arc on all four corners.
    for (const [px, py] of [[0, 0], [99, 0], [0, 59], [99, 59], [1, 1], [98, 58]]) expect(covered(px, py)).toBe(false);
    // Pixels inside the arc and the straight middle are filled.
    for (const [px, py] of [[r, 0], [0, r], [50, 30], [99, 30], [50, 59], [r, 59]]) expect(covered(px, py)).toBe(true);
    // The strips never leave the rectangle.
    for (const s of strips) {
      expect(s.x).toBeGreaterThanOrEqual(0);
      expect(s.y).toBeGreaterThanOrEqual(0);
      expect(s.x + s.w).toBeLessThanOrEqual(100 + 1e-9);
      expect(s.y + s.h).toBeLessThanOrEqual(60 + 1e-9);
    }
  });

  it("covers the area of a rounded rectangle and reduces to one quad without a radius", () => {
    const strips = roundedRectStrips(10, 20, 100, 60, 12);
    const area = strips.reduce((sum, s) => sum + s.w * s.h, 0);
    const expected = 100 * 60 - (4 - Math.PI) * 12 * 12;
    expect(Math.abs(area - expected)).toBeLessThan(6);
    expect(roundedRectStrips(10, 20, 100, 60, 0)).toEqual([{ x: 10, y: 20, w: 100, h: 60 }]);
  });

  it("clamps the radius for clips narrower or shorter than two radii", () => {
    const strips = roundedRectStrips(0, 0, 8, 60, 12);
    for (const s of strips) { expect(s.w).toBeGreaterThan(0); expect(s.x + s.w).toBeLessThanOrEqual(8); }
    expect(roundedRectStrips(0, 0, 0, 10, 4)).toEqual([]);
  });
});
