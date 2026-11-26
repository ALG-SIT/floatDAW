// @vitest-environment jsdom
import { expect, it, vi } from "vitest";
import { drawTimelineRuler, timelineGridMarks } from "./WebGL2Renderer";

it("projects the partial bar and 3/8 beats onto the same ruler coordinates", () => {
  const view = {
    startSample: 48_000, endSample: 144_000, widthPx: 192, heightPx: 400,
    trackCount: 1, laneHeightPx: 80, sampleRate: 48_000, tempoBpm: 120, dpr: 1,
    meterSegments: [{ id: "start", start_beat: 0, time_signature: { numerator: 4, denominator: 4 } },
      { id: "three", start_beat: 2_880_000, time_signature: { numerator: 3, denominator: 8 } }],
  };
  const marks = timelineGridMarks(view);
  expect(marks.slice(0, 5).map(({ x, isBar }) => [x, isBar])).toEqual([[0, false], [48, true], [72, false], [96, false], [120, true]]);
  const fills = vi.fn();
  drawTimelineRuler({ fillText: vi.fn(), fillRect: fills } as unknown as CanvasRenderingContext2D, view);
  expect(fills.mock.calls.map(([x]) => x)).toContain(48);
  expect(timelineGridMarks({ ...view, widthPx: 128 }).filter(mark => !mark.isBar).map(mark => mark.x)).toEqual([0]);
});

it("draws musical positions without tempo labels, even at a tempo change", () => {
  const labels = vi.fn<(label: string, x: number, y: number) => void>();
  const ctx = { fillText: labels, fillRect: vi.fn(), measureText: () => ({ width: 55 }) } as unknown as CanvasRenderingContext2D;
  drawTimelineRuler(ctx, {
    startSample: 0, endSample: 192_000, widthPx: 960, heightPx: 400,
    trackCount: 1, laneHeightPx: 80, sampleRate: 48_000, tempoBpm: 120, dpr: 1,
    tempoChanges: [{ id: "origin", start_sample: 0, start_beat: 0, bpm: 120, curve: "constant" }],
  });
  expect(labels.mock.calls.map(([label]) => label)).toContain("1");
  expect(labels.mock.calls.map(([label]) => label)).not.toContain("120.0 BPM");
});
