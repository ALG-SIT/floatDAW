import { expect, it } from "vitest";
import { groupPreviewRegions } from "./groupPreview";
import type { ClipDetail } from "./types";
import type { Viewport } from "./renderer";

const timebase: Viewport = { startSample: 0, endSample: 100_000, widthPx: 1000, heightPx: 100,
  trackCount: 1, laneHeightPx: 80, sampleRate: 48_000, tempoBpm: 120, dpr: 1 };
function clip(id: string, start: number, len: number, musical = false): ClipDetail {
  return { clip_id: id, gain_db: 0, fades: { fade_in: null, fade_out: null },
    placement: { type: musical ? "musical" : "absolute", start }, extent: { type: musical ? "musical" : "samples", len },
    content: { type: "midi", value: { local_start: 0, local_len: 960_000, notes: [] } } };
}

it("merges touching and overlapping member clips without painting across gaps", () => {
  const first = clip("a", 0, 24_000);
  const second = clip("b", 480_000, 960_000, true);
  const touching = clip("c", 36_000, 6_000);
  const later = clip("d", 60_000, 10_000);
  expect(groupPreviewRegions([later, touching, second, first, clip("empty", 90_000, 0)], timebase)).toEqual([
    { start: 0, end: 42_000, clips: [first, second, touching] },
    { start: 60_000, end: 70_000, clips: [later] },
  ]);
});
