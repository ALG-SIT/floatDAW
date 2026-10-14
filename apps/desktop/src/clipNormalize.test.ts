import { describe, expect, it, vi } from "vitest";
import { normalizeClipGainFromPeaks } from "./clipNormalize";

describe("normalizeClipGainFromPeaks", () => {
  it("does not commit gain when either stereo channel query fails", async () => {
    const query = vi.fn(async (channel: number) => {
      if (channel === 1) throw new Error("right channel query failed");
      return { data: [0.25, -0.25] };
    });
    const commit = vi.fn();
    await expect(normalizeClipGainFromPeaks(query, commit)).rejects.toThrow("right channel query failed");
    expect(query).toHaveBeenCalledTimes(2);
    expect(commit).not.toHaveBeenCalled();
  });

  it("uses the larger channel peak and accepts an empty mono right channel", async () => {
    const query = vi.fn(async (channel: number) => ({ data: channel === 0 ? [0.25] : [] }));
    const commit = vi.fn();
    await normalizeClipGainFromPeaks(query, commit);
    expect(commit).toHaveBeenCalledWith(20 * Math.log10(4));
  });
});
