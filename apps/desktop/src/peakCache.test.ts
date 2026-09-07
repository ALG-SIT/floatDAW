import { describe, expect, it } from "vitest";
import type { PeakData } from "./renderer";
import { garbageCollectPeakCache, needsPeakRequest } from "./peakCache";

const peak = (startFrame: number, endFrame: number, bins = 100): PeakData => ({
  data: new Float32Array(bins * 2), startFrame, endFrame, bins, mediaId: "media-a",
});

describe("timeline peak cache", () => {
  it("does not refetch unchanged clips when an unrelated commit increments revision", () => {
    const cache = new Map([["clip", peak(10, 110)]]);
    expect(needsPeakRequest(cache, { clipId: "clip", mediaId: "media-a", startFrame: 10, endFrame: 110, bins: 100 })).toBe(false);
    // Revision is intentionally absent from the cache key/request.
    expect(needsPeakRequest(cache, { clipId: "clip", mediaId: "media-a", startFrame: 10, endFrame: 110, bins: 80 })).toBe(false);
    expect(needsPeakRequest(cache, { clipId: "clip", mediaId: "media-b", startFrame: 10, endFrame: 110, bins: 80 })).toBe(true);
  });

  it("refetches only the split/trim clips whose source coverage changed", () => {
    const cache = new Map([
      ["left", peak(0, 100)], ["right", peak(100, 200)], ["untouched", peak(0, 200)],
    ]);
    const requests = [
      { clipId: "left", mediaId: "media-a", startFrame: 0, endFrame: 80, bins: 100 },
      { clipId: "right", mediaId: "media-a", startFrame: 80, endFrame: 200, bins: 100 },
      { clipId: "untouched", mediaId: "media-a", startFrame: 0, endFrame: 200, bins: 100 },
    ].filter((request) => needsPeakRequest(cache, request));
    expect(requests.map(({ clipId }) => clipId)).toEqual(["left", "right"]);
  });

  it("garbage collects deleted and replaced clip ids", () => {
    const cache = new Map([["deleted", peak(0, 10)], ["live", peak(0, 10)]]);
    const pending = new Map([["deleted", "old"], ["live", "current"]]);
    expect(garbageCollectPeakCache(cache, pending, new Set(["live"]))).toEqual(["deleted"]);
    expect([...cache.keys()]).toEqual(["live"]);
    expect([...pending.keys()]).toEqual(["live"]);
  });
});
