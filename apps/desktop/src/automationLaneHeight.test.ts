// @vitest-environment jsdom

import { describe, expect, it, beforeEach } from "vitest";
import { clampAutomationLaneHeight, readAutomationLaneHeights, writeAutomationLaneHeights } from "./automationLaneHeight";

describe("automation lane height preferences", () => {
  beforeEach(() => localStorage.clear());
  it("persists independent lane heights and clamps malformed stored values", () => {
    writeAutomationLaneHeights({ a: 80, b: 130 });
    expect(readAutomationLaneHeights()).toEqual({ a: 80, b: 130 });
    localStorage.setItem("float-automation-lane-heights", JSON.stringify({ a: -2, b: 999, bad: "70" }));
    expect(readAutomationLaneHeights()).toEqual({ a: 48, b: 240 });
    expect(clampAutomationLaneHeight(NaN)).toBe(60);
    localStorage.setItem("float-automation-lane-heights", "{");
    expect(readAutomationLaneHeights()).toEqual({});
  });
});
