import { describe, expect, it } from "vitest";
import { clipToPixels, type Viewport } from "./renderer";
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
      stretch: "none",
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
});
