import { describe, expect, it } from "vitest";
import { peakQueryPlan, visibleWaveformColumns } from "./waveform";

function peaks(bins: number, startFrame = 0, endFrame = 1_440_000) {
  const data = new Float32Array(bins * 2);
  for (let i = 0; i < bins; i++) { data[i * 2] = -0.5; data[i * 2 + 1] = 0.5; }
  return { data, bins, startFrame, endFrame, mediaId: "media" };
}

describe("waveform range and screen mapping", () => {
  it("always queries the complete 30-second source and caps detail", () => {
    expect(peakQueryPlan(4_800, 1_440_000, 100)).toEqual({ startFrame: 4_800, endFrame: 1_444_800, bins: 50 });
    expect(peakQueryPlan(4_800, 1_440_000, 100_000)?.bins).toBe(8_192);
  });

  it("covers every scrolled viewport with work bounded by screen pixels", () => {
    const peak = peaks(8_192);
    for (const zoom of [0.05, 0.5, 2, 20]) {
      const fullW = 1_440_000 * zoom;
      for (const fraction of [0, 0.1, 0.5, 0.9, 0.99]) {
        const viewportLeft = Math.min(fullW - 640, fullW * fraction);
        const columns = visibleWaveformColumns(peak, 0, 1_440_000, -viewportLeft, fullW, 0, 640);
        expect(columns.length).toBeGreaterThan(0);
        expect(columns.length).toBeLessThanOrEqual(640);
        expect(columns[0].x).toBeLessThanOrEqual(1);
        expect(columns.at(-1)!.x + columns.at(-1)!.width).toBeGreaterThanOrEqual(Math.min(639, fullW - viewportLeft - 1));
      }
    }
  });

  it("maps stretched clips and non-zero source offsets across the full viewport", () => {
    const columns = visibleWaveformColumns(peaks(1024, 48_000, 1_344_000), 48_000, 1_296_000,
      -9_000, 12_960, 0, 900);
    expect(columns).toHaveLength(900);
    expect(columns[0].x).toBe(0);
    expect(columns.at(-1)!.x + columns.at(-1)!.width).toBe(900);
  });

  it("preserves full visible coverage when a shared renderer budget requires decimation", () => {
    const columns = visibleWaveformColumns(peaks(8_192), 0, 1_440_000, 0, 20_000, 5_000, 6_000, 32);
    expect(columns.length).toBeLessThanOrEqual(32);
    expect(columns[0].x).toBe(5_000);
    expect(columns.at(-1)!.x + columns.at(-1)!.width).toBe(6_000);
  });
});
