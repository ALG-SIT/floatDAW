import { describe, expect, it, vi } from "vitest";
import { normalizeClipGainFromPeaks } from "./clipNormalize";

describe("normalizeClipGainFromPeaks", () => {
  it("does not commit gain when a real stereo channel query fails", async () => {
    const query = vi.fn(async (channel: number) => {
      if (channel === 1) throw new Error("right channel query failed");
      return { data: [0.25, -0.25], channels: 2 };
    });
    const commit = vi.fn();
    await expect(normalizeClipGainFromPeaks(query, commit)).rejects.toThrow("right channel query failed");
    expect(query).toHaveBeenCalledTimes(2);
    expect(commit).not.toHaveBeenCalled();
  });

  it("queries only the available channel on mono media", async () => {
    const query = vi.fn(async () => ({ data: [0.25], channels: 1 }));
    const commit = vi.fn();
    await normalizeClipGainFromPeaks(query, commit);
    expect(query).toHaveBeenCalledTimes(1);
    expect(commit).toHaveBeenCalledWith(20 * Math.log10(4));
  });

  it("uses every channel peak for multichannel media", async () => {
    const query = vi.fn(async (channel: number) => ({
      data: channel === 0 ? [0.1] : channel === 1 ? [0.2] : [0.5],
      channels: 3,
    }));
    const commit = vi.fn();
    await normalizeClipGainFromPeaks(query, commit);
    expect(query.mock.calls.map(([channel]) => channel).sort()).toEqual([0, 1, 2]);
    expect(commit).toHaveBeenCalledWith(20 * Math.log10(2));
  });
});
