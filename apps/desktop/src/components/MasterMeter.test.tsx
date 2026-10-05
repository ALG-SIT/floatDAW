import { updateMetering } from "../meteringStore";
import { describe, expect, it } from "vitest";
import React from "react";
import { renderToString } from "react-dom/server";
import MasterMeter from "./MasterMeter";
import { MasterMeterView } from "../types";

describe("MasterMeter Component", () => {
  it("renders correctly with null data (defaults)", () => {
    const html = renderToString(<MasterMeter  />);
    expect(html).toContain("master-meter-container");
    expect(html).toContain("−∞");
    expect(html).not.toContain("-∞");
    // Integrated loudness is unmeasured, not minus infinity.
    expect(html).toMatch(/integrated-value">—</);
  });

  it("renders correctly with specific values", () => {
    const data: MasterMeterView = {
      lufs_m: -12.5,
      lufs_s: -14.2,
      lufs_i: -15.8,
      true_peak_db: -0.5,
    };
    updateMetering({ master: data });
    const html = renderToString(<MasterMeter  />);
    expect(html).toContain("-12.5");
    expect(html).toContain("-14.2");
    expect(html).toContain("-15.8");
    expect(html).toContain("-0.5");
    expect(html).toContain("dBTP");
  });

  it("uses short readout labels with the long names as tooltips", () => {
    const html = renderToString(<MasterMeter />);
    expect(html).toContain("<span>TP</span>");
    expect(html).toContain('title="True Peak (dBTP)"');
    expect(html).toContain('title="Momentary (LUFS)"');
  });
});
