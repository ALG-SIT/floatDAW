// @vitest-environment jsdom
import { act, useEffect, useRef, useState } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { CommitHoldStore, useCommitHolds } from "./commitHold";

const sleep = (ms: number) => new Promise(resolve => setTimeout(resolve, ms));
const frame = () => new Promise<void>(resolve => requestAnimationFrame(() => resolve()));

describe("CommitHoldStore", () => {
  it("同じkeyの新しい操作が古い保持を置き換え、古い世代では解除できない", () => {
    const store = new CommitHoldStore<number>();
    const first = store.begin("a", () => 1);
    const second = store.begin("a", () => 2);
    expect(store.release("a", first)).toBe(false);
    expect(store.view(0)).toBe(2);
    expect(store.release("a", second)).toBe(true);
    expect(store.view(0)).toBe(0);
  });

  it("propsが保持を反映したら解除し、反映前は残す", () => {
    const store = new CommitHoldStore<number>();
    store.begin("a", source => source === 5 ? source : 5);
    expect(store.reconcile(0)).toBe(false);
    expect(store.view(0)).toBe(5);
    expect(store.reconcile(5)).toBe(true);
    expect(store.size).toBe(0);
  });

  it("scopeが変わると全て破棄する", () => {
    const store = new CommitHoldStore<number>();
    store.resetScope("project-a");
    store.begin("a", () => 9);
    expect(store.resetScope("project-a")).toBe(false);
    expect(store.resetScope("project-b")).toBe(true);
    expect(store.view(1)).toBe(1);
  });

  it("確定成功の印が付いた保持だけを猶予後に解除する", () => {
    const store = new CommitHoldStore<number>();
    const settled = store.begin("a", () => 3);
    store.begin("b", () => 4);
    store.settle("a", settled);
    expect(store.releaseSettled()).toBe(true);
    expect(store.size).toBe(1);
  });
});

/** バックエンドの反映を `latency`ms 遅らせるIPC付きの小さな編集部品。 */
function Harness({ latency, outcome = "ok", scope = "p1", log }: {
  latency: number; outcome?: "ok" | "fail" | "throw"; scope?: string; log: { shown: number[]; api?: { commit: (x: number) => Promise<boolean>; setScope: (s: string) => void } };
}) {
  const [committed, setCommitted] = useState(10);
  const [drag, setDrag] = useState<number | null>(null);
  const [currentScope, setCurrentScope] = useState(scope);
  const { view, hold } = useCommitHolds(committed, currentScope);
  const shown = drag ?? view;
  const shownRef = useRef(shown);
  shownRef.current = shown;
  useEffect(() => { log.shown.push(shown); });
  useEffect(() => {
    log.api = {
      setScope: setCurrentScope,
      commit: (x: number) => {
        setDrag(null);
        return hold(source => source === x ? source : x, async () => {
          await sleep(latency);
          if (outcome === "throw") throw new Error("ipc");
          if (outcome === "fail") return false;
          setCommitted(x);
          return true;
        });
      },
    };
  });
  return <span id="shown">{shown}</span>;
}

let host: HTMLElement;
let root: ReturnType<typeof createRoot>;
beforeEach(() => { host = document.createElement("div"); document.body.append(host); root = createRoot(host); });
afterEach(async () => { await act(async () => root.unmount()); host.remove(); });

describe("確定後のちらつき（遅延付きIPC）", () => {
  it("保持なしのドラッグ確定は編集前の値に戻って見える（再現の対照）", async () => {
    const log = { shown: [] as number[], api: undefined as never };
    await act(async () => root.render(<Harness latency={60} log={log} />));
    // 保持を使わない旧来の確定: ドラッグ中の値を捨てて props（旧値）を見せる。
    const probe = { shown: [] as number[] };
    function Old() {
      const [committed, setCommitted] = useState(10);
      const [drag, setDrag] = useState<number | null>(40);
      const shown = drag ?? committed;
      useEffect(() => { probe.shown.push(shown); });
      useEffect(() => {
        setDrag(null);
        void sleep(60).then(() => setCommitted(40));
      }, []);
      return <span>{shown}</span>;
    }
    await act(async () => root.render(<Old />));
    await act(async () => { await sleep(120); });
    expect(probe.shown).toContain(10);
  });

  it("確定の直後からpropsが反映されるまで、毎フレーム確定後の値を表示し続ける", async () => {
    const log = { shown: [] as number[], api: undefined as never };
    await act(async () => root.render(<Harness latency={100} log={log} />));
    await act(async () => { await frame(); });
    // 確定操作の開始後だけ、rAFごとに実際のDOMの表示値を採取する。
    const sampled: string[] = [];
    let running = true;
    let armed = false;
    const sampler = async () => {
      while (running) { await frame(); if (armed) sampled.push(host.querySelector("#shown")!.textContent ?? ""); }
    };
    const loop = sampler();
    let result = false;
    armed = true;
    // 実アプリと同じく act の外でスケジューラに描画させる（act内では描画が確定まで遅延する）。
    const env = globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean };
    const previous = env.IS_REACT_ACT_ENVIRONMENT;
    env.IS_REACT_ACT_ENVIRONMENT = false;
    const pending = (log.api as unknown as { commit: (x: number) => Promise<boolean> }).commit(40);
    await sleep(160);
    result = await pending;
    env.IS_REACT_ACT_ENVIRONMENT = previous;
    // 負荷で rAF が間引かれても検証フレーム数を確保する。
    while (sampled.length < 6) await frame();
    running = false; await loop;
    expect(result).toBe(true);
    expect(sampled.length).toBeGreaterThan(5);
    // 確定後（40）のあと、編集前の 10 は一度も表示されない。
    expect(log.shown).not.toContain(undefined);
    const afterCommit = log.shown.slice(log.shown.indexOf(40));
    expect(afterCommit.every(value => value === 40)).toBe(true);
    expect(sampled.filter(value => value === "10")).toHaveLength(0);
    expect(host.querySelector("#shown")!.textContent).toBe("40");
  });

  it("失敗・例外では保持を解除して実際の状態（編集前）へ戻る", async () => {
    for (const outcome of ["fail", "throw"] as const) {
      const log = { shown: [] as number[], api: undefined as never };
      await act(async () => root.render(<Harness latency={20} outcome={outcome} log={log} />));
      let result = true;
      await act(async () => { result = await (log.api as unknown as { commit: (x: number) => Promise<boolean> }).commit(40); });
      await act(async () => { await sleep(30); });
      expect(result).toBe(false);
      expect(host.querySelector("#shown")!.textContent).toBe("10");
    }
  });

  it("プロジェクト切替（scope変更）で保持を破棄する", async () => {
    const log = { shown: [] as number[], api: undefined as never };
    await act(async () => root.render(<Harness latency={500} log={log} />));
    const api = log.api as unknown as { commit: (x: number) => Promise<boolean>; setScope: (s: string) => void };
    await act(async () => { void api.commit(40); });
    expect(host.querySelector("#shown")!.textContent).toBe("40");
    await act(async () => { api.setScope("p2"); });
    expect(host.querySelector("#shown")!.textContent).toBe("10");
    await act(async () => { await sleep(520); });
  });

  it("確定が成功してもpropsが一致しないときは猶予（8フレーム）後に権威あるpropsへ戻る", async () => {
    let api!: { commit: () => Promise<boolean> };
    function Rounded() {
      const [committed] = useState(10);
      const { view, hold } = useCommitHolds(committed);
      useEffect(() => { api = { commit: () => hold(() => 41, async () => { await sleep(10); return true; }) }; });
      return <span id="shown">{view}</span>;
    }
    await act(async () => root.render(<Rounded />));
    await act(async () => { await api.commit(); });
    expect(host.querySelector("#shown")!.textContent).toBe("41");
    await act(async () => { for (let i = 0; i < 12; i++) await frame(); });
    expect(host.querySelector("#shown")!.textContent).toBe("10");
  });

  it("猶予中に同じkeyで次の確定があっても、後の確定は自分の猶予を最後まで保つ", async () => {
    let api!: { commit: (x: number) => Promise<boolean> };
    function Twice() {
      const [committed] = useState(10);
      const { view, hold } = useCommitHolds(committed);
      useEffect(() => { api = { commit: (x) => hold(() => x, async () => true, "value") }; });
      return <span id="shown">{view}</span>;
    }
    await act(async () => root.render(<Twice />));
    await act(async () => { await api.commit(40); });
    await act(async () => { for (let i = 0; i < 6; i++) await frame(); });
    await act(async () => { await api.commit(50); });
    // 最初の確定の猶予が切れる頃（あと数フレーム）でも、後の確定の値を表示し続ける。
    await act(async () => { for (let i = 0; i < 4; i++) await frame(); });
    expect(host.querySelector("#shown")!.textContent).toBe("50");
    await act(async () => { for (let i = 0; i < 12; i++) await frame(); });
    expect(host.querySelector("#shown")!.textContent).toBe("10");
  });
});
