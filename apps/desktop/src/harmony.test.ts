import { describe, expect, it } from "vitest";
import {
  TICKS_PER_QUARTER,
  chordAt,
  chordName,
  chordPitchClasses,
  detectChord,
  detectChordProgression,
  detectKey,
  diatonicChords,
  freeChordLength,
  keyAt,
  keyContains,
  keyPrefersFlats,
  voiceChords,
  type TimelineNote,
} from "./harmony";
import type { ChordEvent, Harmony } from "./types";

const BAR = 4 * TICKS_PER_QUARTER;
const chord = (id: string, bar: number, bars: number, root: number, quality: ChordEvent["symbol"]["quality"]): ChordEvent =>
  ({ id, start: bar * BAR, length: bars * BAR, symbol: { root, quality } });

describe("chord names and pitch classes (mirrors float-core)", () => {
  it("formats lead-sheet names", () => {
    expect(chordName({ root: 9, quality: "minor7" })).toBe("Am7");
    expect(chordName({ root: 7, quality: "dominant7", tensions: ["thirteen", "flat9"] })).toBe("G7(b9,13)");
    expect(chordName({ root: 0, quality: "major", bass: 4 })).toBe("C/E");
    expect(chordName({ root: 10, quality: "major" }, true)).toBe("Bb");
  });

  it("lists tensions once and excludes the slash bass", () => {
    expect(chordPitchClasses({ root: 2, quality: "minor7", tensions: ["nine", "eleven"], bass: 0 })).toEqual([2, 5, 9, 0, 4, 7]);
  });

  it("picks flat spelling for flat keys", () => {
    expect(keyPrefersFlats({ tonic: 0, mode: "major" })).toBe(false);
    expect(keyPrefersFlats({ tonic: 5, mode: "major" })).toBe(true);
    expect(keyPrefersFlats({ tonic: 2, mode: "natural_minor" })).toBe(true);
    expect(keyContains({ tonic: 9, mode: "natural_minor" }, 0)).toBe(true);
    expect(keyContains({ tonic: 9, mode: "natural_minor" }, 1)).toBe(false);
  });
});

describe("lookups", () => {
  const harmony: Harmony = {
    key_signatures: [
      { id: "k2", position: 2 * BAR, tonic: 7, mode: "major" },
      { id: "k1", position: BAR, tonic: 0, mode: "major" },
    ],
    chords: [chord("a", 0, 1, 0, "major"), chord("b", 2, 2, 7, "major")],
  };
  it("applies the first key before its position and later keys from theirs", () => {
    expect(keyAt(harmony, 0)?.id).toBe("k1");
    expect(keyAt(harmony, 2 * BAR - 1)?.id).toBe("k1");
    expect(keyAt(harmony, 2 * BAR)?.id).toBe("k2");
  });
  it("finds chords and the free space between them", () => {
    expect(chordAt(harmony, BAR - 1)?.id).toBe("a");
    expect(chordAt(harmony, BAR)).toBeNull();
    expect(freeChordLength(harmony, BAR, 4 * BAR)).toBe(BAR);
    expect(freeChordLength(harmony, 0, BAR)).toBe(0);
    expect(freeChordLength(harmony, 0, BAR, "a")).toBe(BAR);
  });
});

describe("voicing", () => {
  it("keeps upper voices in range and moves smoothly between chords", () => {
    const progression = [chord("1", 0, 1, 0, "major"), chord("2", 1, 1, 5, "major"), chord("3", 2, 1, 7, "dominant7"), chord("4", 3, 1, 0, "major")];
    const notes = voiceChords(progression, { bass: false });
    const byStart = new Map<number, number[]>();
    for (const note of notes) byStart.set(note.start, [...(byStart.get(note.start) ?? []), note.key]);
    const voicings = [...byStart.values()].map(keys => keys.sort((a, b) => a - b));
    for (const keys of voicings) {
      expect(Math.min(...keys)).toBeGreaterThanOrEqual(48);
      expect(Math.max(...keys)).toBeLessThanOrEqual(72);
    }
    // Every chord's pitch classes are present.
    expect(new Set(voicings[2].map(key => key % 12))).toEqual(new Set([7, 11, 2, 5]));
    // Smooth leading: the top voice never leaps more than a fourth.
    for (let index = 1; index < voicings.length; index++) {
      expect(Math.abs(Math.max(...voicings[index]) - Math.max(...voicings[index - 1]))).toBeLessThanOrEqual(5);
    }
  });

  it("adds a slash bass below the voicing", () => {
    const notes = voiceChords([{ id: "x", start: 0, length: BAR, symbol: { root: 0, quality: "major", bass: 4 } }]);
    const bass = Math.min(...notes.map(note => note.key));
    expect(bass % 12).toBe(4);
    expect(bass).toBeLessThan(48);
    expect(notes.every(note => note.len === BAR && note.start === 0)).toBe(true);
  });
});

describe("detection", () => {
  const triad = (bar: number, keys: number[]): TimelineNote[] => keys.map(key => ({ start: bar * BAR, len: BAR, key }));

  it("names common chords from pitch-class weights", () => {
    const weights = (classes: number[]) => Array.from({ length: 12 }, (_, pc) => (classes.includes(pc) ? 1 : 0));
    expect(detectChord(weights([0, 4, 7]))).toEqual({ root: 0, quality: "major" });
    expect(detectChord(weights([9, 0, 4]))).toEqual({ root: 9, quality: "minor" });
    expect(detectChord(weights([7, 11, 2, 5]))).toEqual({ root: 7, quality: "dominant7" });
    expect(detectChord(weights([0, 4, 7]), 4)).toEqual({ root: 0, quality: "major", bass: 4 });
    expect(detectChord(new Array(12).fill(0))).toBeNull();
  });

  it("builds a merged progression bar by bar", () => {
    let next = 0;
    const notes = [
      ...triad(0, [48, 52, 55]), ...triad(1, [48, 52, 55]),
      ...triad(2, [45, 48, 52]), ...triad(3, [43, 47, 50, 53]),
    ];
    const chords = detectChordProgression(notes, 0, 4 * BAR, BAR, () => `c${next++}`);
    expect(chords.map(c => [c.start / BAR, c.length / BAR, chordName(c.symbol)])).toEqual([
      [0, 2, "C"], [2, 1, "Am"], [3, 1, "G7"],
    ]);
  });

  it("estimates keys from melodies", () => {
    const scale = (tonic: number, steps: number[]) => steps.map((step, index) => ({ start: index * TICKS_PER_QUARTER, len: TICKS_PER_QUARTER, key: 60 + tonic + step }));
    expect(detectKey([...scale(0, [0, 2, 4, 5, 7, 9, 11, 12]), ...triad(2, [60, 64, 67])])).toEqual({ tonic: 0, mode: "major" });
    expect(detectKey([...scale(9, [0, 2, 3, 5, 7, 8, 10, 12]), ...triad(2, [57, 60, 64]), ...triad(3, [57, 60, 64])])).toEqual({ tonic: 9, mode: "natural_minor" });
    expect(detectKey([])).toBeNull();
  });

  it("lists diatonic chords", () => {
    expect(diatonicChords({ tonic: 0, mode: "major" }).map(s => chordName(s))).toEqual(["C", "Dm", "Em", "F", "G", "Am", "Bdim"]);
    expect(diatonicChords({ tonic: 9, mode: "natural_minor" }, true).map(s => chordName(s))).toEqual(["Am7", "Bm7b5", "Cmaj7", "Dm7", "Em7", "Fmaj7", "G7"]);
    expect(diatonicChords({ tonic: 0, mode: "major_pentatonic" })).toEqual([]);
  });
});
