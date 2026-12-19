import { stripDbToUnit, stripUnitToDb, stripMeterUnit, METER_TICKS, STRIP_MINOR_TICK_UNITS, STRIP_TICKS } from "./dbMapping";
import { describe, expect, it } from "vitest";
import { dbToUnit, FADER_MAX_DB, FADER_MIN_DB, formatDb, formatLevelReadout, NEG_INFINITY, NO_READING, unitToDb, UNITY_POSITION } from "./dbMapping";

describe("strip scales", () => {
  it("keeps the extended tail reversible and unity at 20% from the top", () => {
    for (let db = -90; db <= 6; db += 0.25) expect(stripUnitToDb(stripDbToUnit(db))).toBeCloseTo(db, 8);
    expect(stripDbToUnit(0)).toBe(.8);
    expect(stripUnitToDb(0)).toBe(-90);
  });
  it("splits every printed interval into quarters on the labelled curve", () => {
    expect(STRIP_MINOR_TICK_UNITS).toHaveLength((STRIP_TICKS.length - 1) * 3);
    STRIP_TICKS.slice(1).forEach((db, i) => {
      const upper = stripDbToUnit(STRIP_TICKS[i]);
      const lower = stripDbToUnit(db);
      const minors = STRIP_MINOR_TICK_UNITS.slice(i * 3, i * 3 + 3);
      [upper, ...minors, lower].reduce((prev, unit) => {
        expect(prev - unit).toBeCloseTo((upper - lower) / 4, 10);
        return unit;
      });
    });
  });
  it("aligns each output level with its own mark", () => {
    METER_TICKS.forEach((db, i) => expect(stripMeterUnit(10 ** (-db / 20))).toBeCloseTo(1 - i / 13));
    expect(stripMeterUnit(0)).toBe(0);
    expect(stripMeterUnit(2)).toBe(1);
  });
});

describe("level readouts", () => {
  it("uses the single U+2212 minus-infinity glyph everywhere", () => {
    expect(NEG_INFINITY).toBe("−∞");
    expect(formatDb(-Infinity)).toBe(NEG_INFINITY);
    expect(formatLevelReadout(-70)).toBe(NEG_INFINITY);
    expect(formatLevelReadout(Number.NaN)).toBe(NEG_INFINITY);
    expect(formatLevelReadout(-70, -70, NO_READING)).toBe("—");
    expect(formatLevelReadout(-12.34)).toBe("-12.3");
  });
});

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
