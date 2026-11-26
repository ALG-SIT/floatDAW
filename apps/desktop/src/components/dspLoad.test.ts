import { describe, expect, it } from "vitest";
import { dspPercent, dspTone } from "./dspLoad";

describe("DSP deadline utilization", () => {
  it("compares processing p99 with the hardware deadline without capping overload", () => {
    expect(dspPercent("ProcessingDuration", 2_000_000, 5)).toBe(40);
    expect(dspPercent("ProcessingDuration", 6_000_000, 5)).toBe(120);
  });
  it("does not report load from arrival spacing or unavailable measurements", () => {
    expect(dspPercent("ArrivalInterval", 5_000_000, 5)).toBeNull();
    expect(dspPercent("ProcessingDuration", 0, 5)).toBeNull();
    expect(dspPercent("ProcessingDuration", 1_000, null)).toBeNull();
  });
  it("warns at 70%, goes red at 90% or on an underrun", () => {
    expect([69.9, 70, 89.9, 90].map(p => dspTone(p, 0))).toEqual(["normal", "warn", "warn", "danger"]);
    expect(dspTone(null, 1)).toBe("danger");
  });
});
