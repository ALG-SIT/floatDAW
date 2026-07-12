import { describe, expect, it } from "vitest";
import { beatTickToSample, clipToPixels, sampleToBeatTick, type Viewport } from "./renderer";
import type { ClipDetail } from "./types";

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
      tempoChanges: [
        { id: "origin", start_beat: 0, start_sample: 0, bpm: 120, curve: "constant" },
        { id: "slow", start_beat: 3_840_000, start_sample: 96_000, bpm: 60, curve: "constant" },
      ],
    };
    expect(beatTickToSample(4_800_000, mapped)).toBe(144_000);
    expect(sampleToBeatTick(144_000, mapped)).toBe(4_800_000);
    const musical = {
      ...clip,
      placement: { type: "musical" as const, start: 4_800_000 },
      extent: { type: "musical" as const, len: 960_000 },
    };
    expect(clipToPixels(musical, 0, mapped)?.fullW).toBe(480);
  });
});
