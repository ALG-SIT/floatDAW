import { useCallback, useEffect, useMemo, useRef, useState } from "react";

/**
 * 確定直後の「編集前の状態が1〜数フレーム見える」問題を防ぐ共通の仕組み。
 *
 * ドラッグ等を確定すると、画面はドラッグ中のプレビューを消してバックエンドの確定データ
 * （props）を表示に戻す。確定データが props に届くまでの間（IPC往復と再取得）は props が
 * 編集前のままなので、その間だけ編集前の形が見えてしまう。
 *
 * そこで確定の瞬間に「確定後の姿」を保持（Hold）として登録し、props へ重ねて表示する。
 * - 対象ID（`key`）と操作の世代（`gen`）で識別する。同じ`key`の新しい操作は古い保持を置き換え、
 *   古い応答が新しい操作の保持を消すことはない。
 * - 反映された props が保持と一致したら（`apply(source) === source`）解除する。
 * - 失敗・取消（`false` または例外）では即座に解除して実際の状態へ戻す。
 * - プロジェクト切替（`scope`の変化）とアンマウントでは全て破棄する。
 * - 確定が成功しても props が一致しない（バックエンドが値を丸めた等）場合は、成功通知から
 *   約8フレーム（反映のイベントが成功応答より遅れても間に合う長さ）後に解除し、権威ある props を表示する。
 *
 * 保持は表示だけに作用し、プロジェクト状態の変更は従来どおり Command / CommandBus を通る。
 */

/** `source` に確定後の姿を重ねる。すでに反映済み（何も変えない）なら同じ参照を返す。 */
export type HoldApply<S> = (source: S) => S;

interface Hold<S> {
  key: string;
  gen: number;
  apply: HoldApply<S>;
  settled: boolean;
}

/** フレームワーク非依存の保持ストア。React フックとテストの両方から使う。 */
export class CommitHoldStore<S> {
  private holds: Hold<S>[] = [];
  private nextGen = 0;
  private scope: unknown = undefined;

  /** 保持を登録する。同じ`key`があれば置き換える。戻り値は操作の世代。 */
  begin(key: string, apply: HoldApply<S>): number {
    const gen = ++this.nextGen;
    this.holds = this.holds.filter(hold => hold.key !== key);
    this.holds.push({ key, gen, apply, settled: false });
    return gen;
  }

  /** 世代が一致する保持だけを解除する。古い応答では新しい操作の保持を消さない。 */
  release(key: string, gen: number): boolean {
    const before = this.holds.length;
    this.holds = this.holds.filter(hold => !(hold.key === key && hold.gen === gen));
    return this.holds.length !== before;
  }

  /** 確定が成功した印を付ける。以降は props が一致するか、猶予後に解除される。 */
  settle(key: string, gen: number): void {
    const hold = this.holds.find(candidate => candidate.key === key && candidate.gen === gen);
    if (hold) hold.settled = true;
  }

  get size(): number {
    return this.holds.length;
  }

  /** プロジェクト切替などで`scope`が変わったら全て破棄する。変化したら true。 */
  resetScope(scope: unknown): boolean {
    if (Object.is(scope, this.scope)) return false;
    this.scope = scope;
    if (this.holds.length === 0) return false;
    this.holds = [];
    return true;
  }

  clear(): void {
    this.holds = [];
  }

  /** props に保持を順に重ねた表示用の値。保持がなければ`source`そのもの。 */
  view(source: S): S {
    let current = source;
    for (const hold of this.holds) current = hold.apply(current);
    return current;
  }

  /** props がすでに保持を反映していたら、その保持を解除する。変化があれば true。 */
  reconcile(source: S): boolean {
    let current = source;
    const kept: Hold<S>[] = [];
    for (const hold of this.holds) {
      const next = hold.apply(current);
      if (next === current) continue;
      current = next;
      kept.push(hold);
    }
    const changed = kept.length !== this.holds.length;
    this.holds = kept;
    return changed;
  }

  /** 確定成功済みで、なお props と一致しない保持を解除する（権威ある props を表示する）。 */
  releaseSettled(): boolean {
    const kept = this.holds.filter(hold => !hold.settled);
    const changed = kept.length !== this.holds.length;
    this.holds = kept;
    return changed;
  }
}

/** 成功通知から props の再描画までを待つ猶予（フレーム数）。 */
const SETTLE_GRACE_FRAMES = 8;

function afterFrames(frames: number, callback: () => void): () => void {
  if (typeof requestAnimationFrame !== "function") {
    const timer = setTimeout(callback, frames * 16);
    return () => clearTimeout(timer);
  }
  let remaining = frames;
  let id = 0;
  const step = () => {
    remaining -= 1;
    if (remaining <= 0) callback();
    else id = requestAnimationFrame(step);
  };
  id = requestAnimationFrame(step);
  return () => cancelAnimationFrame(id);
}

let anonymousHold = 0;

export interface CommitHolds<S> {
  /** props に確定後の姿を重ねた表示用の値。 */
  view: S;
  /**
   * 確定後の姿を保持して`operation`を実行する。呼び出し側のイベントハンドラ内で
   * ドラッグ状態を消す setState と同じバッチで描画される。`operation` が false を返すか
   * 例外を投げたら保持を解除する（`undefined` は成功扱い）。
   */
  hold: (apply: HoldApply<S>, operation: () => unknown, key?: string) => Promise<boolean>;
}

/**
 * `source`（バックエンドから届いた props）に確定後の姿を重ねるフック。
 * `scope` が変わると（プロジェクト切替）すべて破棄する。
 */
export function useCommitHolds<S>(source: S, scope?: unknown): CommitHolds<S> {
  const storeRef = useRef<CommitHoldStore<S> | null>(null);
  if (storeRef.current === null) storeRef.current = new CommitHoldStore<S>();
  const store = storeRef.current;
  const [version, setVersion] = useState(0);
  const mounted = useRef(true);
  const cancels = useRef(new Set<() => void>());
  store.resetScope(scope);

  const view = useMemo(() => store.view(source), [store, source, version, scope]);

  useEffect(() => {
    if (store.reconcile(source)) setVersion(value => value + 1);
  }, [store, source, version]);

  useEffect(() => {
    mounted.current = true;
    const pending = cancels.current;
    return () => {
      mounted.current = false;
      store.clear();
      for (const cancel of pending) cancel();
      pending.clear();
    };
  }, [store]);

  const hold = useCallback((apply: HoldApply<S>, operation: () => unknown, key?: string) => {
    const holdKey = key ?? `hold-${++anonymousHold}`;
    const gen = store.begin(holdKey, apply);
    setVersion(value => value + 1);
    const fail = () => {
      if (store.release(holdKey, gen) && mounted.current) setVersion(value => value + 1);
      return false;
    };
    let result: unknown;
    try {
      result = operation();
    } catch {
      return Promise.resolve(fail());
    }
    return Promise.resolve(result).then(value => {
      if (value === false || value === null) return fail();
      store.settle(holdKey, gen);
      const cancel = afterFrames(SETTLE_GRACE_FRAMES, () => {
        cancels.current.delete(cancel);
        // 自分の世代だけを解除する。直後に別の確定があっても、その猶予は奪わない。
        if (mounted.current && store.release(holdKey, gen)) setVersion(current => current + 1);
      });
      cancels.current.add(cancel);
      return true;
    }, fail);
  }, [store]);

  return { view, hold };
}
