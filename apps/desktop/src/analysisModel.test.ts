import { describe, expect, it } from "vitest";
import {
  balanceFindings,
  dynamicsVerdict,
  formatClock,
  formatDb,
  linearToDb,
  plrDb,
  stereoVerdict,
  targetVerdict,
  truePeakVerdict,
} from "./analysisModel";

describe("analysisModel", () => {
  it("compares loudness against targets with a 1 dB tolerance", () => {
    expect(targetVerdict(-14.8, -14)).toEqual({ kind: "on", db: 0.8 });
    expect(targetVerdict(-9, -14)).toEqual({ kind: "louder", db: 5 });
    expect(targetVerdict(-20, -14)).toEqual({ kind: "quieter", db: 6 });
  });

  it("classifies true peak around 0 and -1 dBTP", () => {
    expect(truePeakVerdict(0.1)).toBe("danger");
    expect(truePeakVerdict(-0.5)).toBe("warn");
    expect(truePeakVerdict(-1)).toBe("ok");
  });

  it("derives dynamics from peak-to-loudness ratio", () => {
    expect(plrDb(-10, -1)).toBe(9);
    expect(dynamicsVerdict(4)).toBe("squashed");
    expect(dynamicsVerdict(9)).toBe("typical");
    expect(dynamicsVerdict(16)).toBe("dynamic");
  });

  it("flags only clear tonal outliers", () => {
    const even = { low_db: -15, low_mid_db: -17, mid_db: -22, high_mid_db: -28, high_db: -38 };
    expect(balanceFindings(even)).toEqual([]);
    expect(balanceFindings({ ...even, low_db: -5 })).toEqual(["bassHeavy"]);
    expect(balanceFindings({ ...even, low_db: -30 })).toEqual(["thinLow"]);
    expect(balanceFindings({ ...even, high_mid_db: -18 })).toEqual(["bright"]);
    expect(balanceFindings({ ...even, high_db: -60 })).toEqual(["dull"]);
  });

  it("classifies stereo correlation", () => {
    expect(stereoVerdict(-0.2)).toBe("phase");
    expect(stereoVerdict(0.1)).toBe("wide");
    expect(stereoVerdict(0.6)).toBe("healthy");
    expect(stereoVerdict(0.99)).toBe("narrow");
  });

  it("formats values", () => {
    expect(formatClock(65.25)).toBe("1:05.3");
    expect(formatClock(2)).toBe("0:02.0");
    expect(formatDb(Number.NEGATIVE_INFINITY)).toBe("-∞");
    expect(formatDb(null)).toBe("-∞");
    expect(formatDb(-9.24)).toBe("-9.2");
    expect(linearToDb(0)).toBe(Number.NEGATIVE_INFINITY);
    expect(linearToDb(0.5)).toBeCloseTo(-6.02, 2);
  });
});
