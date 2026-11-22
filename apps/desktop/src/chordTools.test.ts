import { describe, expect, it } from "vitest";
import { TICKS_PER_QUARTER, chordName, voiceChords, voicingPitchClasses } from "./harmony";
import { CHORD_TRACK_INSTRUMENT, clipsSpan, makeChordsToMidiBatch, makeConformBatch, makeDetectChordsBatch, makeDetectKeyBatch, timelineNotesOf } from "./chordTools";
import type { ClipDetail, Harmony, MidiNote } from "./types";

const BAR = 4 * TICKS_PER_QUARTER;
const t = (key: string) => key;
let counter = 0;
const id = () => `id-${counter++}`;

function midiClip(clipId: string, startBar: number, bars: number, notes: MidiNote[], localStart = 0): ClipDetail {
  return {
    clip_id: clipId,
    placement: { type: "musical", start: startBar * BAR },
    extent: { type: "musical", len: bars * BAR },
    content: { type: "midi", value: { notes, events: [], local_start: localStart, local_len: bars * BAR } },
    fades: { fade_in: null, fade_out: null } as unknown as ClipDetail["fades"],
    gain_db: 0,
  };
}

const chord = (keys: number[], bar: number): MidiNote[] => keys.map(key => ({ start: bar * BAR, len: BAR, key, velocity: 90 }));

describe("chord tools", () => {
  it("maps clip-local notes to timeline ticks using local_start", () => {
    const clip = midiClip("c", 2, 1, [{ start: BAR, len: BAR / 2, key: 60, velocity: 100 }], BAR);
    expect(timelineNotesOf(clip)).toEqual([{ start: 2 * BAR, len: BAR / 2, key: 60 }]);
    expect(clipsSpan([clip])).toEqual({ start: 2 * BAR, end: 3 * BAR });
  });

  it("detects a progression over the selection as one replace_chords command", () => {
    const clip = midiClip("c", 0, 2, [...chord([48, 52, 55], 0), ...chord([45, 48, 52], 1)]);
    const batch = makeDetectChordsBatch([clip], undefined, t as never, id)!;
    expect(batch.commands).toHaveLength(1);
    const command = batch.commands[0];
    expect(command.kind).toBe("replace_chords");
    if (command.kind !== "replace_chords") return;
    expect(command.payload.start).toBe(0);
    expect(command.payload.end).toBe(2 * BAR);
    expect(command.payload.chords.map(c => chordName(c.symbol))).toEqual(["C", "Am"]);
    expect(makeDetectChordsBatch([], undefined, t as never)).toBeNull();
  });

  it("keeps chords between separate selected clips and the outside part of crossing chords", () => {
    const first = midiClip("a", 0, 1, chord([48, 52, 55], 0));
    const ninth = midiClip("b", 8, 1, chord([43, 47, 50], 0));
    const harmony: Harmony = {
      key_signatures: [],
      chords: [
        { id: "keep", start: 3 * BAR, length: BAR, symbol: { root: 5, quality: "major" } },
        { id: "cross", start: 7 * BAR, length: 3 * BAR, symbol: { root: 9, quality: "minor" } },
      ],
    };
    const batch = makeDetectChordsBatch([first, ninth], harmony, t as never, id)!;
    const replaces = batch.commands.filter(c => c.kind === "replace_chords");
    expect(replaces.map(c => c.kind === "replace_chords" && [c.payload.start, c.payload.end])).toEqual([[0, BAR], [8 * BAR, 9 * BAR]]);
    const upserts = batch.commands.flatMap(c => (c.kind === "upsert_chord" ? [c.payload.chord] : []));
    // The crossing Am keeps bar 8 (head, same id) and bar 10 (tail, new id).
    expect(upserts.map(c => [c.id === "cross" ? "cross" : "new", c.start / BAR, c.length / BAR])).toEqual([["cross", 7, 1], ["new", 9, 1]]);
    expect(batch.commands.findIndex(c => c.kind === "replace_chords" && c.payload.start === 8 * BAR))
      .toBeGreaterThan(batch.commands.findIndex(c => c.kind === "upsert_chord"));
    expect(batch.commands.some(c => c.kind === "delete_chord" || (c.kind === "upsert_chord" && c.payload.chord.id === "keep"))).toBe(false);
  });

  it("adds a key change at the selection instead of rewriting the opening key", () => {
    const harmony: Harmony = {
      key_signatures: [{ id: "intro", position: 0, tonic: 0, mode: "major" }, { id: "a", position: 8 * BAR, tonic: 9, mode: "major" }],
      chords: [],
    };
    const dMajor = midiClip("d", 12, 2, [...chord([50, 54, 57], 0), ...chord([55, 59, 62], 1), ...chord([57, 61, 64], 1), { start: 0, len: BAR, key: 61, velocity: 90 }]);
    const command = makeDetectKeyBatch([dMajor], harmony, t as never, id)!.commands[0];
    if (command.kind !== "upsert_key_signature") throw new Error("expected key");
    expect(command.payload.key.id).not.toBe("intro");
    expect(command.payload.key.position).toBe(12 * BAR);
    expect(command.payload.key.tonic).toBe(2);
    const atChange = midiClip("e", 8, 1, [...chord([57, 61, 64], 0), { start: 0, len: BAR, key: 50, velocity: 90 }, { start: 0, len: BAR, key: 56, velocity: 90 }]);
    const update = makeDetectKeyBatch([atChange], harmony, t as never, id)!.commands[0];
    if (update.kind === "upsert_key_signature") expect(update.payload.key.id).toBe("a");
  });

  it("keeps tensions in voicings by dropping the fifth first", () => {
    const c79 = { root: 0, quality: "dominant7" as const, tensions: ["nine" as const] };
    expect(voicingPitchClasses(c79, 4).sort((a, b) => a - b)).toEqual([0, 2, 4, 10]);
    const notes = voiceChords([{ id: "x", start: 0, length: BAR, symbol: c79 }], { bass: false });
    expect(notes.map(note => note.key % 12)).toContain(2);
  });

  it("updates the first key instead of stacking a second key at bar 1", () => {
    const melody = midiClip("m", 0, 2, [...chord([57, 60, 64], 0), ...chord([57, 60, 64], 1), { start: 0, len: BAR, key: 59, velocity: 90 }]);
    const harmony: Harmony = { key_signatures: [{ id: "k", position: 0, tonic: 0, mode: "major" }], chords: [] };
    const batch = makeDetectKeyBatch([melody], harmony, t as never, id)!;
    const command = batch.commands[0];
    expect(command.kind).toBe("upsert_key_signature");
    if (command.kind !== "upsert_key_signature") return;
    expect(command.payload.key.id).toBe("k");
    expect(command.payload.key.position).toBe(0);
    expect(command.payload.key.tonic).toBe(9);
  });

  it("renders chords into a new piano track clip that starts at the first chord", () => {
    const harmony: Harmony = {
      key_signatures: [],
      chords: [
        { id: "a", start: BAR, length: BAR, symbol: { root: 0, quality: "major" } },
        { id: "b", start: 2 * BAR, length: 2 * BAR, symbol: { root: 7, quality: "major" } },
      ],
    };
    const batch = makeChordsToMidiBatch(harmony, null, "Chords", t as never, id)!;
    expect(batch.commands.map(c => c.kind)).toEqual(["add_track", "insert_effect", "add_clip"]);
    const insert = batch.commands[1];
    if (insert.kind === "insert_effect") expect(insert.payload.plugin_id).toBe(CHORD_TRACK_INSTRUMENT);
    const add = batch.commands[2];
    if (add.kind !== "add_clip" || add.payload.content.type !== "midi") throw new Error("expected MIDI clip");
    expect(add.payload.placement).toEqual({ type: "musical", start: BAR });
    expect(add.payload.extent).toEqual({ type: "musical", len: 3 * BAR });
    const starts = [...new Set(add.payload.content.value.notes.map(note => note.start))];
    expect(starts).toEqual([0, BAR]);
    expect(makeChordsToMidiBatch({ key_signatures: [], chords: [] }, null, "x", t as never)).toBeNull();
  });

  it("conforms only clips that have notes", () => {
    const withNotes = midiClip("a", 0, 1, chord([61], 0));
    const empty = midiClip("b", 1, 1, []);
    const batch = makeConformBatch([withNotes, empty], "scale", t as never)!;
    expect(batch.commands).toEqual([{ kind: "conform_notes", payload: { clip_id: "a", note_ids: withNotes.content.type === "midi" ? withNotes.content.value.notes : [], mode: "scale" } }]);
    expect(makeConformBatch([empty], "chord", t as never)).toBeNull();
  });
});
