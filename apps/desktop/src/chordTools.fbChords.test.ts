import { describe, expect, it } from "vitest";
import { makeChordToMidiClipBatch } from "./chordTools";
import { pasteChordAt, pasteKeyAt } from "./chordClipboard";
import { TICKS_PER_QUARTER } from "./harmony";
import type { ChordEvent, Harmony, TrackDetail } from "./types";

const BAR = 4 * TICKS_PER_QUARTER;
const t = (key: string) => key;
const chord: ChordEvent = { id: "am7", start: 2 * BAR, length: BAR, symbol: { root: 9, quality: "minor7" } };
const track = (kind: string) => ({ track_id: "trk", kind }) as unknown as TrackDetail;

describe("makeChordToMidiClipBatch", () => {
  it("MIDIトラックにコードの長さの1リージョンだけを作る（トラック追加なし・元のコードは触らない）", () => {
    let n = 0;
    const batch = makeChordToMidiClipBatch(chord, track("midi"), t as never, () => `id${++n}`)!;
    expect(batch.commands).toHaveLength(1);
    const command = batch.commands[0];
    expect(command.kind).toBe("add_clip");
    if (command.kind !== "add_clip") throw new Error("unreachable");
    expect(command.payload).toMatchObject({
      track: "trk",
      placement: { type: "musical", start: 2 * BAR },
      extent: { type: "musical", len: BAR },
      content: { type: "midi", value: { local_start: 0, local_len: BAR } },
    });
    const content = command.payload.content;
    if (content.type !== "midi") throw new Error("unreachable");
    expect(content.value.notes.length).toBeGreaterThanOrEqual(4);
    expect(content.value.notes.every(note => note.start === 0 && note.len === BAR)).toBe(true);
    expect(batch.label).toBe("fbChords.cmdChordToMidi");
  });

  it("MIDI以外のトラック・トラックなし・長さ0では作らない", () => {
    expect(makeChordToMidiClipBatch(chord, track("audio"), t as never)).toBeNull();
    expect(makeChordToMidiClipBatch(chord, null, t as never)).toBeNull();
    expect(makeChordToMidiClipBatch({ ...chord, length: 0 }, track("midi"), t as never)).toBeNull();
  });
});

describe("chordClipboard", () => {
  const harmony: Harmony = { key_signatures: [{ id: "k", position: 0, tonic: 0, mode: "major" }], chords: [chord] };
  it("コードは新しいUUID・指定位置。重なる位置は null、ぶつかるときは縮める", () => {
    const pasted = pasteChordAt(harmony, chord, 0, () => "new")!;
    expect(pasted).toMatchObject({ id: "new", start: 0, length: BAR });
    expect(pasteChordAt(harmony, chord, 2 * BAR + 10)).toBeNull();
    expect(pasteChordAt(harmony, chord, BAR + BAR / 2, () => "n")!.length).toBe(BAR / 2);
  });
  it("キーは新しいUUID・指定の小節頭。同じ位置は null", () => {
    expect(pasteKeyAt(harmony, harmony.key_signatures[0], 4 * BAR, () => "nk")).toMatchObject({ id: "nk", position: 4 * BAR });
    expect(pasteKeyAt(harmony, harmony.key_signatures[0], 0)).toBeNull();
  });
});
