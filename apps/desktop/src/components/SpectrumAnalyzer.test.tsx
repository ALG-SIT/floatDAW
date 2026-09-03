import { updateMetering } from "../meteringStore";
import { describe, expect, it } from "vitest";
import React from "react";
import { renderToString } from "react-dom/server";
import SpectrumAnalyzer from "./SpectrumAnalyzer";
import { MasterSpectrumView } from "../types";

describe("SpectrumAnalyzer Component", () => {
  it("renders canvas element with null data", () => {
    const html = renderToString(<SpectrumAnalyzer  />);
    expect(html).toContain("canvas");
  });

  it("renders canvas with spectrum data", () => {
    const data: MasterSpectrumView = {
      sample_rate: 44100,
      fft_size: 1024,
      bin_hz: 43.066,
      magnitudes_db: [-40, -45, -50, -55, -60],
    };
    updateMetering({ spectrum: data });
    const html = renderToString(<SpectrumAnalyzer  />);
    expect(html).toContain("canvas");
  });
});
