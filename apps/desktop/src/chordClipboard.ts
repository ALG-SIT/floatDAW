/**
 * コード・キーのコピー＆ペースト。貼り付けは新しいUUIDで、既存の upsert コマンドに載せる。
 * 重複する位置には貼らない（黙って上書きしない）。
 */
import { chordOverlaps, freeChordLength } from "./harmony";
import type { ChordEvent, Harmony, KeySignature } from "./types";

export type ChordClipboardItem =
  | { kind: "chord"; chord: ChordEvent }
  | { kind: "key"; key: KeySignature };

let clipboard: ChordClipboardItem | null = null;

export function copyToChordClipboard(item: ChordClipboardItem | null): void {
  clipboard = item ? structuredClone(item) : null;
}

export function readChordClipboard(): ChordClipboardItem | null {
  return clipboard ? structuredClone(clipboard) : null;
}

export function clearChordClipboard(): void {
  clipboard = null;
}

/**
 * `tick`（グリッドへ丸め済み）に置くコード。重なる位置では null。
 * 次のコードにぶつかるときだけ、手前までに縮める（既存のコードは変えない）。
 */
export function pasteChordAt(
  harmony: Harmony | undefined,
  source: ChordEvent,
  tick: number,
  makeId: () => string = () => crypto.randomUUID(),
): ChordEvent | null {
  const start = Math.max(0, Math.round(tick));
  const length = freeChordLength(harmony, start, source.length);
  if (length <= 0 || chordOverlaps(harmony, start, length)) return null;
  return { ...structuredClone(source), id: makeId(), start, length };
}

/** `barStart`（小節頭）に置くキー。同じ位置に既にキーがあれば null。 */
export function pasteKeyAt(
  harmony: Harmony | undefined,
  source: KeySignature,
  barStart: number,
  makeId: () => string = () => crypto.randomUUID(),
): KeySignature | null {
  const position = Math.max(0, Math.round(barStart));
  if ((harmony?.key_signatures ?? []).some(key => key.position === position)) return null;
  return { ...structuredClone(source), id: makeId(), position };
}
