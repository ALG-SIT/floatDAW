import { describe, expect, it } from "vitest";
import { beatTickToSample, clipToPixels, meterPosition, nearestBarTick, sampleToBeatTick, type Viewport } from "./renderer";
import type { ClipDetail } from "./types";
import projectionContract from "./fixtures/time_projection_contract.json";

const clip: ClipDetail = {
  clip_id: "clip-1",
  placement: { type: "absolute", start: 0 },
  extent: { type: "samples", len: 1_000 },
  content: {
    type: "audio",
    value: {
      media_id: "media-1",
      source_start: 0,
      source_len: 1_000,
      stretch: { type: "none" },
    },
  },
  fades: { fade_in: null, fade_out: null },
  gain_db: 0,
};

const viewport: Viewport = {
  startSample: 250,
  endSample: 750,
  widthPx: 1_000,
  heightPx: 400,
  trackCount: 1,
  laneHeightPx: 80,
  sampleRate: 48_000,
  tempoBpm: 120,
  dpr: 1,
};

describe("clipToPixels", () => {
  it("projects 3/4 and 6/8 bars with meter-change anchors", () => {
    const meters = projectionContract.meter_segments.map((segment, index) => ({
      id: `meter-${index}`,
      start_beat: segment.start_beat,
      time_signature: { numerator: segment.numerator, denominator: segment.denominator },
    }));
    for (const item of projectionContract.meter_cases) {
      expect(meterPosition(item.tick, meters)).toEqual({
        bar: item.bar, beat: item.beat, isBar: item.is_bar,
      });
    }
    expect(nearestBarTick(6_900_000, meters)).toBe(5_760_000);
    expect(nearestBarTick(7_300_000, meters)).toBe(8_640_000);
  });

  it("preserves the full clip geometry while clipping its visible rectangle", () => {
    expect(clipToPixels(clip, 0, viewport)).toEqual({
      x: 0,
      w: 1_000,
      y: 0,
      h: 80,
      fullX: -500,
      fullW: 2_000,
    });
  });

  it("uses piecewise tempo anchors for musical clips and roundtrips boundaries", () => {
    const mapped: Viewport = {
      ...viewport,
      startSample: 0,
      endSample: 200_000,
      widthPx: 2_000,
      tempoChanges: projectionContract.tempo_changes.map((change, index) => ({
        id: `tempo-${index}`, ...change, curve: "constant" as const,
      })),
    };
    for (const item of projectionContract.tempo_cases) {
      expect(beatTickToSample(item.tick, mapped)).toBe(item.sample);
      expect(sampleToBeatTick(item.sample, mapped)).toBe(item.tick);
    }
    const musical = {
      ...clip,
      placement: { type: "musical" as const, start: 4_800_000 },
      extent: { type: "musical" as const, len: 960_000 },
    };
    expect(clipToPixels(musical, 0, mapped)?.fullW).toBe(480);
  });
});
