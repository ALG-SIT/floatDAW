// @vitest-environment jsdom
import { beforeEach, describe, expect, it } from "vitest";
import { QUANTIZE_GRIDS, defaultQuantizePreferences, quantizePayload, quantizeRegionCommands, readQuantizePreferences, saveQuantizePreferences } from "./quantizePreferences";
import type { ClipDetail } from "./types";

describe("quantize preferences", () => {
  beforeEach(() => localStorage.clear());
  it("maps every straight and triplet grid to integral ticks", () => {
    expect(QUANTIZE_GRIDS).toHaveLength(14);
    expect(QUANTIZE_GRIDS.map(grid => quantizePayload({ ...defaultQuantizePreferences, grid }).grid)).toEqual([
      3840000, 1920000, 960000, 480000, 240000, 120000, 60000,
      2560000, 1280000, 640000, 320000, 160000, 80000, 40000,
    ]);
  });
  it("persists settings and tolerates corrupt or out-of-range preferences", () => {
    const settings = { grid: "1/64t" as const, strength: 0.5, swing: 0.75, quantizeEnd: true };
    saveQuantizePreferences(settings);
    expect(readQuantizePreferences()).toEqual(settings);
    expect(quantizePayload(settings)).toEqual({ grid: 40000, strength: 0.5, swing: 0.75, quantize_end: true });
    localStorage.setItem("float.quantize.preferences", "broken");
    expect(readQuantizePreferences()).toEqual(defaultQuantizePreferences);
    localStorage.setItem("float.quantize.preferences", JSON.stringify({ grid: "bad", strength: 9, swing: -1 }));
    expect(readQuantizePreferences()).toEqual({ grid: "1/16", strength: 1, swing: 0, quantizeEnd: false });
  });
  it("targets only visible notes in each selected MIDI region", () => {
    const notes = [0, 100, 199, 200].map(start => ({ start, len: 10, key: 60, velocity: 90 }));
    const clip: ClipDetail = { clip_id: "a", placement: { type: "musical", start: 0 }, extent: { type: "musical", len: 100 }, content: { type: "midi", value: { notes, events: [], local_start: 100, local_len: 100 } }, fades: { fade_in: null, fade_out: null }, gain_db: 0 };
    const commands = quantizeRegionCommands([clip, { ...clip, clip_id: "b" }], defaultQuantizePreferences);
    expect(commands).toHaveLength(2);
    expect(commands[0].payload.note_ids).toEqual(notes.slice(1, 3));
    expect(commands[1].payload.clip_id).toBe("b");
  });
});
