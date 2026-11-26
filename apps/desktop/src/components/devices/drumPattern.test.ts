import { expect, test } from "vitest";
import { TICKS_PER_QUARTER as Q } from "../../renderer";
import { drumPattern } from "./drumPattern";
import type { DrumEditorTrack } from "../../types";

const track: DrumEditorTrack = {
  tempo_changes: [{ id: "tempo", start_beat: 0, start_sample: 0, bpm: 120, curve: "constant" }],
  meter_segments: [{ id: "meter", start_beat: 0, time_signature: { numerator: 3, denominator: 4 } }],
  markers: [{ id: "verse", name: "Verse", position: { type: "musical", start: 0 } }],
  clips: [{ id: "drums", placement: { type: "musical", start: 3 * Q }, extent: { type: "musical", len: 4 * Q },
    content: { type: "midi", value: { local_start: Q, local_len: 4 * Q, notes: [
      { key: 36, start: 0, len: Q, velocity: 100 },
      { key: 36, start: Q, len: Q, velocity: 100 },
      { key: 42, start: Q * 4.25, len: Q, velocity: 100 },
      { key: 39, start: Q * 5, len: Q, velocity: 100 },
      { key: 60, start: Q, len: Q, velocity: 100 },
    ] } } }],
};

test("draws actual note onsets in consecutive 3/4 bars, respecting trim and mapped pitches", () => {
  const result = drumPattern(track, 48000, 72000, [36, 38, 39, 42]);
  expect(result).toMatchObject({ bar: 2, columns: 24, playStep: 0, section: "Verse", clipId: "drums",
    rows: [{ pad: 0, hits: [0] }, { pad: 3, hits: [13] }] });
});

test("hides the pattern when no mapped onsets remain in the displayed bars", () => {
  expect(drumPattern(track, 48000, 240000, [36, 38, 39, 42])).toBeNull();
});
