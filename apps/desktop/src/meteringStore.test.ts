import { describe, it, expect, beforeEach } from "vitest";
import {
  updateMetering,
  getMetering,
  resetMeteringForTest,
} from "./meteringStore";

describe("meteringStore", () => {
  beforeEach(() => {
    resetMeteringForTest();
  });

  it("stores and retrieves metering data", () => {
    updateMetering({
      tracks: {
        track1: [0.5, 0.8],
      },
    });

    const data = getMetering();
    expect(data.tracks.track1).toEqual([0.5, 0.8]);
  });

  it("preserves tuple reference when values are identical (prevents spurious re-renders)", () => {
    updateMetering({
      tracks: {
        track1: [0.2, 0.4],
        track2: [0.1, 0.1],
      },
    });

    const firstTuple1 = getMetering().tracks.track1;
    const firstTuple2 = getMetering().tracks.track2;

    // Simulate next poll with same values for track1, but new array instances
    updateMetering({
      tracks: {
        track1: [0.2, 0.4],
        track2: [0.7, 0.9], // changed
      },
    });

    const secondTuple1 = getMetering().tracks.track1;
    const secondTuple2 = getMetering().tracks.track2;

    // track1 values didn't change -> MUST keep identical reference for useTrackMeter
    expect(secondTuple1).toBe(firstTuple1);

    // track2 values changed -> MUST have new reference
    expect(secondTuple2).not.toBe(firstTuple2);
    expect(secondTuple2).toEqual([0.7, 0.9]);
  });

  it("removes deleted tracks from full snapshot while preserving surviving tuple references", () => {
    updateMetering({
      tracks: {
        track1: [0.3, 0.3],
        track2: [0.4, 0.4],
      },
    });

    const tuple1 = getMetering().tracks.track1;
    expect(getMetering().tracks.track2).toBeDefined();

    // Next snapshot omits track2 (track was deleted)
    updateMetering({
      tracks: {
        track1: [0.3, 0.3],
      },
    });

    // track2 must be removed, not retained
    expect(getMetering().tracks.track2).toBeUndefined();
    expect(Object.keys(getMetering().tracks)).toEqual(["track1"]);
    // track1 reference must still be preserved
    expect(getMetering().tracks.track1).toBe(tuple1);
  });

  it("clears all tracks when empty tracks snapshot is provided", () => {
    updateMetering({
      tracks: {
        track1: [0.1, 0.2],
      },
    });
    expect(getMetering().tracks.track1).toBeDefined();

    updateMetering({
      tracks: {},
    });
    expect(getMetering().tracks).toEqual({});
  });

  it("removes deleted gain reduction entries from full snapshot", () => {
    updateMetering({
      gainReduction: {
        inst1: -3.5,
        inst2: -1.2,
      },
    });
    expect(getMetering().gainReduction.inst2).toBe(-1.2);

    updateMetering({
      gainReduction: {
        inst1: -3.5,
      },
    });
    expect(getMetering().gainReduction.inst2).toBeUndefined();
    expect(getMetering().gainReduction).toEqual({ inst1: -3.5 });

    updateMetering({
      gainReduction: {},
    });
    expect(getMetering().gainReduction).toEqual({});
  });
});
