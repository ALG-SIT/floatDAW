// @vitest-environment jsdom

import { updateMetering } from "../meteringStore";
import { resetMeteringForTest } from "../meteringStore";
import { afterEach, describe, expect, it } from "vitest";
import React, { act } from "react";
import { createRoot } from "react-dom/client";
import { renderToString } from "react-dom/server";
import MasterMeter from "./MasterMeter";
import { MasterMeterView } from "../types";

describe("MasterMeter Component", () => {
  afterEach(() => {
    resetMeteringForTest();
    document.body.innerHTML = "";
  });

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
    expect(html).toContain('transition:none');
  });

  it("uses short readout labels with the long names as tooltips", () => {
    const html = renderToString(<MasterMeter />);
    expect(html).toContain("<span>TP</span>");
    expect(html).toContain('title="True Peak (dBTP)"');
    expect(html).toContain('title="Momentary (LUFS)"');
  });

  it("shows rising loudness immediately and eases only falling bars", () => {
    const host = document.createElement("div");
    document.body.append(host);
    const root = createRoot(host);
    const bars = () => Array.from(host.querySelectorAll(".lufs-bar-fill")) as HTMLElement[];
    const data = (value: number): MasterMeterView => ({
      lufs_m: value,
      lufs_s: value,
      lufs_i: value,
      true_peak_db: -1,
    });

    act(() => {
      updateMetering({ master: data(-10) });
      root.render(<MasterMeter />);
    });
    expect(bars().map((bar) => bar.style.transition)).toEqual(["none", "none", "none"]);

    act(() => updateMetering({ master: data(-30) }));
    expect(bars().map((bar) => bar.style.transition)).toEqual([
      "height 100ms linear",
      "height 120ms linear",
      "height 180ms linear",
    ]);

    act(() => updateMetering({ master: data(-5) }));
    expect(bars().map((bar) => bar.style.transition)).toEqual(["none", "none", "none"]);
    act(() => root.unmount());
  });
});
