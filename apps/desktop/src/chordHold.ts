/**
 * コードの確定後に、反映が届くまで確定後の形を出し続けるフック。
 * 送信直後にドラッグ表示を消すと、反映までの間だけ元の長さ・名前が見える（ちらつき）。
 */
import { useCallback, useEffect, useRef, useState } from "react";
import { chordName } from "./harmony";
import type { ChordEvent } from "./types";

/** 反映されたかを位置・長さ・名前で比べる（バックエンド往復で省略値が変わっても一致させる）。 */
export function sameChord(a: ChordEvent, b: ChordEvent): boolean {
  return a.start === b.start && a.length === b.length && chordName(a.symbol) === chordName(b.symbol);
}

/** 確定が成功したのに反映が届かないときに、保持を諦めるまでの待ち時間（ms）。 */
const SETTLE_MS = 600;

export function useHeldChords(chords: ChordEvent[]) {
  const [held, setHeld] = useState<ReadonlyMap<string, ChordEvent>>(new Map());
  const timers = useRef(new Set<ReturnType<typeof setTimeout>>());

  // 反映された（またはコードが消えた）保持は外す。
  useEffect(() => {
    setHeld(previous => {
      let next: Map<string, ChordEvent> | null = null;
      for (const [id, chord] of previous) {
        const current = chords.find(item => item.id === id);
        if (!current || sameChord(current, chord)) (next ??= new Map(previous)).delete(id);
      }
      return next ?? previous;
    });
  }, [chords]);

  useEffect(() => () => timers.current.forEach(clearTimeout), []);

  /** `pending` は送信の完了。失敗（reject か `false`）なら直ちに元の表示へ戻す。 */
  const hold = useCallback((chord: ChordEvent, pending: Promise<unknown> | void | unknown) => {
    setHeld(previous => new Map(previous).set(chord.id, chord));
    const release = () => setHeld(previous => {
      if (previous.get(chord.id) !== chord) return previous;
      const next = new Map(previous);
      next.delete(chord.id);
      return next;
    });
    const later = () => {
      const timer = setTimeout(() => { timers.current.delete(timer); release(); }, SETTLE_MS);
      timers.current.add(timer);
    };
    Promise.resolve(pending).then(result => (result === false ? release() : later()), release);
  }, []);

  return { held, hold };
}
