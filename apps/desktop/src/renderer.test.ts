import { describe, expect, it } from "vitest";
import { barPositionToTick, beatTickToSample, clipToPixels, meterPosition, midiNotePixelRange, midiNoteSampleRange, nearestBarTick, sampleToBeatTick, sampleToX, tickToBarPosition, type Viewport } from "./renderer";
import type { ClipDetail } from "./types";
import projectionContract from "./fixtures/time_projection_contract.json";

const clip: ClipDetail = {
  clip_id: "clip-1",
  placement: { type: "absolute", start: 0 },
  extent: { type: "samples", len: 1_000 },
  content: {
    type: "audio",
    value: {
      media_id: "media-1",
      source_start: 0,
      source_len: 1_000,
      stretch: { type: "none" },
    },
  },
  fades: { fade_in: null, fade_out: null },
  gain_db: 0,
};

const viewport: Viewport = {
  startSample: 250,
  endSample: 750,
  widthPx: 1_000,
  heightPx: 400,
  trackCount: 1,
  laneHeightPx: 80,
  sampleRate: 48_000,
  tempoBpm: 120,
  dpr: 1,
};

describe("clipToPixels", () => {
  it("projects 3/4 and 6/8 bars with meter-change anchors", () => {
    const meters = projectionContract.meter_segments.map((segment, index) => ({
      id: `meter-${index}`,
      start_beat: segment.start_beat,
      time_signature: { numerator: segment.numerator, denominator: segment.denominator },
    }));
    for (const item of projectionContract.meter_cases) {
      expect(meterPosition(item.tick, meters)).toEqual({
        bar: item.bar, beat: item.beat, isBar: item.is_bar,
      });
    }
    expect(nearestBarTick(6_900_000, meters)).toBe(5_760_000);
    expect(nearestBarTick(7_300_000, meters)).toBe(8_640_000);
    for (const item of projectionContract.meter_cases) {
      expect(barPositionToTick(tickToBarPosition(item.tick, meters), meters)).toBe(item.tick);
    }
  });

  it("roundtrips fractional positions inside an incomplete bar before a meter change", () => {
    const meters = [
      { id: "4-4", start_beat: 0, time_signature: { numerator: 4, denominator: 4 } },
      { id: "3-4", start_beat: 5 * 960_000, time_signature: { numerator: 3, denominator: 4 } },
    ];
    const partialBarTick = 4 * 960_000 + 480_000;
    expect(tickToBarPosition(partialBarTick, meters)).toBe(2.5);
    expect(barPositionToTick(2.5, meters)).toBe(partialBarTick);
    expect(tickToBarPosition(5 * 960_000, meters)).toBe(3);
    expect(barPositionToTick(3, meters)).toBe(5 * 960_000);
  });

  it("uses the last meter segment when multiple changes share a tick", () => {
    const meters = [
      { id: "initial", start_beat: 0, time_signature: { numerator: 4, denominator: 4 } },
      { id: "same-tick-final", start_beat: 0, time_signature: { numerator: 3, denominator: 4 } },
      { id: "next", start_beat: 3 * 960_000, time_signature: { numerator: 6, denominator: 8 } },
    ];
    expect(barPositionToTick(2, meters)).toBe(2_880_000);
    expect(tickToBarPosition(2_880_000, meters)).toBe(2);
    // The meter change starts bar 2 because the preceding 3/4 bar ends here.
    expect(tickToBarPosition(3 * 960_000, meters)).toBe(2);
    expect(meterPosition(3 * 960_000 + 480_000, meters)).toEqual({
      bar: 2, beat: 2, isBar: false,
    });
  });

  it("preserves the full clip geometry while clipping its visible rectangle", () => {
    expect(clipToPixels(clip, 0, viewport)).toEqual({
      x: 0,
      w: 1_000,
      y: 0,
      h: 80,
      fullX: -500,
      fullW: 2_000,
    });
  });

  it("uses piecewise tempo anchors for musical clips and roundtrips boundaries", () => {
    const mapped: Viewport = {
      ...viewport,
      startSample: 0,
      endSample: 200_000,
      widthPx: 2_000,
      tempoChanges: projectionContract.tempo_changes.map((change, index) => ({
        id: `tempo-${index}`, ...change, curve: "constant" as const,
      })),
    };
    for (const item of projectionContract.tempo_cases) {
      expect(beatTickToSample(item.tick, mapped)).toBe(item.sample);
      expect(sampleToBeatTick(item.sample, mapped)).toBe(item.tick);
    }
    const musical = {
      ...clip,
      placement: { type: "musical" as const, start: 4_800_000 },
      extent: { type: "musical" as const, len: 960_000 },
    };
    expect(clipToPixels(musical, 0, mapped)?.fullW).toBe(480);
  });

  it("maps MIDI note positions through each tempo segment and subtracts local_start", () => {
    const mapped: Viewport = {
      ...viewport,
      tempoChanges: [
        { id: "origin", start_beat: 0, start_sample: 0, bpm: 120, curve: "constant" },
        { id: "slower", start_beat: 4 * 960_000, start_sample: 96_000, bpm: 60, curve: "constant" },
      ],
    };
    const musical = {
      ...clip,
      placement: { type: "musical" as const, start: 3 * 960_000 },
      extent: { type: "musical" as const, len: 4 * 960_000 },
      content: { type: "midi" as const, value: {
        local_start: 960_000,
        local_len: 4 * 960_000,
        notes: [], events: [],
      } },
    };
    const range = midiNoteSampleRange(musical, {
      start: 2 * 960_000, len: 960_000, key: 60, velocity: 96,
    }, mapped);
    // local_start rebases the note to one beat after the clip origin (beat 4).
    // The note begins at beat 4 and crosses the tempo boundary. Constant
    // clip-width scaling would put its onset at 114,000 instead of 96,000.
    expect(range).toEqual({ start: 96_000, end: 144_000 });
    const timelineView = { ...mapped, startSample: 72_000, endSample: 240_000, widthPx: 700 };
    const mappedTick = sampleToBeatTick(range.start, timelineView) - musical.placement.start;
    const pianoRollX = mappedTick / 960_000 * 100;
    const timelineX = sampleToX(range.start, timelineView);
    const clipTimelineX = sampleToX(beatTickToSample(musical.placement.start, timelineView), timelineView);
    expect(timelineX - clipTimelineX).toBeCloseTo(pianoRollX);
    expect(midiNotePixelRange(musical, { start: 2 * 960_000, len: 960_000, key: 60, velocity: 96 }, timelineView))
      .toEqual({ start: 100, end: 300 });
  });

  it("keeps a clip placed at bar 2 aligned after a 4/4 to 3/4 meter change", () => {
    const meters = [
      { id: "4-4", start_beat: 0, time_signature: { numerator: 4, denominator: 4 } },
      { id: "3-4", start_beat: 4 * 960_000, time_signature: { numerator: 3, denominator: 4 } },
    ];
    const start = barPositionToTick(2, meters);
    const musical = {
      ...clip,
      placement: { type: "musical" as const, start },
      extent: { type: "musical" as const, len: 3 * 960_000 },
      content: { type: "midi" as const, value: { local_start: 0, local_len: 3 * 960_000, notes: [], events: [] } },
    };
    const range = midiNoteSampleRange(musical, {
      start: 960_000, len: 960_000, key: 60, velocity: 96,
    }, viewport);
    expect(start).toBe(4 * 960_000);
    expect(range).toEqual({ start: beatTickToSample(5 * 960_000, viewport), end: beatTickToSample(6 * 960_000, viewport) });
  });

  it("keeps audio sample geometry aligned with musical placement across a tempo change", () => {
    const mapped: Viewport = {
      ...viewport,
      startSample: 0,
      endSample: 300_000,
      widthPx: 300,
      tempoChanges: [
        { id: "origin", start_beat: 0, start_sample: 0, bpm: 120, curve: "constant" },
        { id: "slow", start_beat: 4 * 960_000, start_sample: 96_000, bpm: 60, curve: "constant" },
      ],
    };
    const musicalAudio = {
      ...clip,
      placement: { type: "musical" as const, start: 4 * 960_000 },
      extent: { type: "musical" as const, len: 4 * 960_000 },
    };
    const absoluteAudio = {
      ...clip,
      placement: { type: "absolute" as const, start: 96_000 },
      extent: { type: "samples" as const, len: 192_000 },
    };
    expect(clipToPixels(musicalAudio, 0, mapped)).toEqual(clipToPixels(absoluteAudio, 0, mapped));
  });
});
