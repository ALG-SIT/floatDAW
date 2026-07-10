import { describe, expect, it } from "vitest";
import { pasteStartSamples, samplesPerBeat, snapIntervalSamples, snapSample } from "./arrangementEditing";

describe("arrangement editing calculations", () => {
  it("uses the real project tempo", () => {
    expect(samplesPerBeat(48_000, 60)).toBe(48_000);
    expect(snapSample(70_000, snapIntervalSamples("beat", 100, 48_000, 60))).toBe(48_000);
  });

  it("selects finer auto snap units as beats become wider", () => {
    expect(snapIntervalSamples("auto", 50, 48_000, 120)).toBe(6_000);
    expect(snapIntervalSamples("auto", 500, 48_000, 120)).toBe(24_000);
    expect(snapIntervalSamples("auto", 2_000, 48_000, 120)).toBe(96_000);
  });

  it("aligns a copied group to the paste point without losing spacing", () => {
    expect(pasteStartSamples([4_000, 10_000, 16_000], 48_000)).toEqual([48_000, 54_000, 60_000]);
  });
});
