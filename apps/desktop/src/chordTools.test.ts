import { describe, expect, it } from "vitest";
import { TICKS_PER_QUARTER, chordName } from "./harmony";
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
    const batch = makeDetectChordsBatch([clip], t as never, id)!;
    expect(batch.commands).toHaveLength(1);
    const command = batch.commands[0];
    expect(command.kind).toBe("replace_chords");
    if (command.kind !== "replace_chords") return;
    expect(command.payload.start).toBe(0);
    expect(command.payload.end).toBe(2 * BAR);
    expect(command.payload.chords.map(c => chordName(c.symbol))).toEqual(["C", "Am"]);
    expect(makeDetectChordsBatch([], t as never)).toBeNull();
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
