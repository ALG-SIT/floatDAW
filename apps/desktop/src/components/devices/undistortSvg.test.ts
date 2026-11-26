import { describe, expect, it } from "vitest";
import { undistortScaleY } from "./undistortSvg";

describe("undistortScaleY", () => {
  it("counter-scales the vertical stretch so text and handles keep their shape", () => {
    // 640x280 viewBox drawn into 690x420: x scale 1.078, y scale 1.5.
    expect(undistortScaleY({ width: 640, height: 280 }, { width: 690, height: 420 })).toBeCloseTo((690 / 640) / 1.5, 6);
    expect(undistortScaleY({ width: 640, height: 280 }, { width: 640, height: 280 })).toBe(1);
  });

  it("falls back to no correction for empty or unmeasured boxes", () => {
    expect(undistortScaleY({ width: 640, height: 280 }, { width: 0, height: 0 })).toBe(1);
    expect(undistortScaleY({ width: 0, height: 280 }, { width: 690, height: 420 })).toBe(1);
  });
});
