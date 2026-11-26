import { describe, expect, it } from "vitest";
import { estimateHarmonics } from "./harmonicAnalysis";

describe("physical instrument harmonics", () => {
  it("keeps the fundamental when the second harmonic is louder", () => {
    const bins = Array<number>(300).fill(-120);
    [ -24, -12, -32, -40, -48, -52, -58, -62 ].forEach((db, i) => { bins[20 * (i + 1)] = db; });
    expect(estimateHarmonics(22, bins)).toEqual({ note: 69, levels: [-24, -12, -32, -40, -48, -52, -58, -62] });
  });
  it("does not assign a note to silence", () => {
    expect(estimateHarmonics(22, Array<number>(300).fill(-120))).toBeNull();
  });
});
