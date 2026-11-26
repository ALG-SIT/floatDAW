// @vitest-environment jsdom
import { expect, it, vi } from "vitest";
import { drawTimelineRuler } from "./WebGL2Renderer";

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
