import { describe, expect, it } from "vitest";
import { dbToUnit, FADER_MAX_DB, FADER_MIN_DB, unitToDb, UNITY_POSITION } from "./dbMapping";

describe("dB fader mapping", () => {
  it("places unity near 78% of travel", () => expect(dbToUnit(0)).toBeCloseTo(UNITY_POSITION));
  it("round-trips representative values", () => {
    for (const db of [-90, -48, -24, -12, -6, 0, 3, 6]) {
      expect(unitToDb(dbToUnit(db))).toBeCloseTo(db, 6);
    }
  });
  it("clamps both boundaries", () => {
    expect(unitToDb(-1)).toBe(FADER_MIN_DB);
    expect(unitToDb(2)).toBe(FADER_MAX_DB);
    expect(dbToUnit(-200)).toBe(0);
    expect(dbToUnit(20)).toBe(1);
  });
});
