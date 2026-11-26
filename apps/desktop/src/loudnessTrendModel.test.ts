import { describe, expect, it } from "vitest";
import { loudnessTrend } from "./loudnessTrendModel";

const range = { start_sample: 100, end_sample: 118 };
const sections = [
  { id: "a", name: "A", start: 95, end: 109 },
  { id: "b", name: "Bridge", start: 109, end: 122 },
];
const series = { first_frame: 3, interval_frames: 2, values: [-20, -20, -20, -4, -14, -14, -14] };

describe("loudnessTrend", () => {
  it("uses fully contained windows and clips section coordinates to the rendered range", () => {
    const result = loudnessTrend(series, range, 2, sections);
    expect(result.points[0]).toEqual({ sample: 103, lufs: -20 });
    expect(result.sections.map(({ start, end }) => [start, end])).toEqual([[100, 109], [109, 118]]);
    expect(result.finding?.section.name).toBe("Bridge");
    expect(result.finding?.difference).toBeCloseTo(6);
  });

  it("compares sections in the energy domain and ignores coincident marker aliases", () => {
    const result = loudnessTrend({ ...series, values: [-25, -25, -25, -4, -4, -20, -10] }, range, 2, [
      ...sections, { id: "alias", name: "Alias", start: 95, end: 109 },
    ]);
    expect(result.sections).toHaveLength(2);
    expect(result.finding?.difference).toBeCloseTo(12.404, 2);
  });

  it("keeps gaps without reporting a result when data is missing or the difference is small", () => {
    expect(loudnessTrend({ ...series, values: [-20, -20, -20, null, -19, -19, -19] }, range, 2, sections)).toMatchObject({
      points: expect.arrayContaining([{ sample: 109, lufs: null }]), finding: null,
    });
    expect(loudnessTrend(series, range, 2, []).finding).toBeNull();
    expect(loudnessTrend(undefined, range, 2, sections).points).toEqual([]);
  });
});
