import { describe, expect, it } from "vitest";
import { noteEdits } from "./commitPredictors";
import type { ClipDetail, MidiNote } from "./types";

const note = (start: number): MidiNote => ({ start, len: 10, key: 60, velocity: 100 }) as MidiNote;
const clip = (starts: number[]): ClipDetail => ({
  clip_id: "c",
  content: { type: "midi", value: { notes: starts.map(note), events: [] } },
}) as unknown as ClipDetail;
const starts = (value: ClipDetail) => value.content.type === "midi" ? value.content.value.notes.map(n => n.start) : [];

describe("noteEdits", () => {
  const moveRight = noteEdits("c", [{ from: note(0), to: note(10) }, { from: note(10), to: note(20) }]);

  it("確定前のノートへ移動後の姿を重ねる", () => {
    expect(starts(moveRight(clip([0, 10])))).toEqual([10, 20]);
  });

  it("互いの元の位置へ動いた同一ノートでも、反映済みの結果は同じ参照のまま返す", () => {
    const applied = clip([10, 20]);
    expect(moveRight(applied)).toBe(applied);
  });

  it("削除が反映されたら同じ参照を返し、まだなら取り除く", () => {
    const remove = noteEdits("c", [{ from: note(0) }]);
    expect(starts(remove(clip([0, 30])))).toEqual([30]);
    const applied = clip([30]);
    expect(remove(applied)).toBe(applied);
  });
});
