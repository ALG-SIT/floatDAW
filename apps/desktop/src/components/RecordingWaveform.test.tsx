// @vitest-environment jsdom
import { renderToStaticMarkup } from "react-dom/server";
import { expect, it } from "vitest";
import type { RecordingStatus } from "../types";
import { RecordingWaveform } from "./RecordingWaveform";

const take: RecordingStatus = {
  recording: true, armed_track: "vocals", input_source: null, input_level: 0, received_note: null,
  preview_start_sample: 1000, preview_frames: 150, preview_bin_frames: 100, preview_peaks: [0.5, 1],
  dropped_samples: 0, count_in_bars: 0, monitor_dropped_events: 0, monitor_forward_failures: 0,
};

function draw(recording: RecordingStatus, startSample = 900) {
  const node = document.createElement("div");
  node.innerHTML = renderToStaticMarkup(<RecordingWaveform recording={recording} width={100} top={120}
    height={24} view={{ startSample, samplesPerPixel: 5 }} />);
  return node.querySelector("svg");
}

it("positions the live waveform at the capture origin and cuts the final bin at the written frame", () => {
  const svg = draw(take)!;
  expect(svg.style.left).toBe("20px");
  expect(svg.style.top).toBe("120px");
  expect(svg.getAttribute("width")).toBe("30");
  expect(svg.querySelector("path")?.getAttribute("d")).toBe("M0 7H20V17H0ZM20 2H30V22H20Z");
  expect(draw(take, 1100)?.getAttribute("width")).toBe("10");
  expect(draw({ ...take, preview_frames: 200 })?.getAttribute("width")).toBe("40");
});

it("draws no invented audio before capture, after stop or outside the viewport", () => {
  expect(draw({ ...take, preview_frames: 0 })).toBeNull();
  expect(draw({ ...take, recording: false })).toBeNull();
  expect(draw(take, 1150)).toBeNull();
});
