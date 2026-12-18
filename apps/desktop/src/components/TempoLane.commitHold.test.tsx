// @vitest-environment jsdom
// テンポ点の確定直後に編集前の位置・BPMが見えないこと（反映100ms遅延、rAFごとのDOM採取）。
import React, { act, useState } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { TempoChange } from "../types";
import { TempoLane } from "./TempoLane";

const sleep = (ms: number) => new Promise(resolve => setTimeout(resolve, ms));
const frame = () => new Promise<void>(resolve => requestAnimationFrame(() => resolve()));
const t = (key: string, vars?: Record<string, string | number>) => key === "tempomap.editBpmAtBar" ? `${vars?.bpm} BPM` : key;
const initial: TempoChange[] = [
  { id: "origin", start_beat: 0, start_sample: 0, bpm: 120, curve: "constant" },
  { id: "change-1", start_beat: 960_000, start_sample: 24_000, bpm: 90, curve: "constant" },
];

function Backend({ latency, outcome = "ok" }: { latency: number; outcome?: "ok" | "fail" }) {
  const [changes, setChanges] = useState(initial);
  const apply = async (id: string, patch: Partial<TempoChange>) => {
    await sleep(latency);
    if (outcome === "fail") return false;
    setChanges(current => current.map(change => change.id === id ? { ...change, ...patch } : change));
    return true;
  };
  return <TempoLane changes={changes} currentBpm={120} startTick={0} endTick={4_000_000} width={620}
    t={t as React.ComponentProps<typeof TempoLane>["t"]}
    onAdd={() => true} onDelete={() => true}
    onMove={(id, beat) => apply(id, { start_beat: Math.round(beat * 960_000) })}
    onSetBpm={(id, bpm) => apply(id, { bpm })}
    onUpdate={(id, beat, bpm) => apply(id, { start_beat: Math.round(beat * 960_000), bpm })} />;
}

let container: HTMLDivElement;
let root: ReturnType<typeof createRoot>;
beforeEach(() => {
  vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(null);
  HTMLElement.prototype.setPointerCapture = vi.fn();
  HTMLElement.prototype.hasPointerCapture = vi.fn(() => false);
  HTMLElement.prototype.releasePointerCapture = vi.fn();
  container = document.createElement("div"); document.body.appendChild(container); root = createRoot(container);
});
afterEach(async () => { await act(async () => root.unmount()); container.remove(); vi.restoreAllMocks(); });

const node = () => container.querySelector<HTMLElement>('.tempo-lane-node[aria-label$="90.0 BPM"], .tempo-lane-node:not(.origin)')!;
const fire = (type: string, x: number) => node().dispatchEvent(new MouseEvent(type, { bubbles: true, button: 0, clientX: x, clientY: 20 }));

async function releaseAndSample<T>(release: () => void, read: () => T, durationMs = 300) {
  const env = globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean };
  const previous = env.IS_REACT_ACT_ENVIRONMENT;
  env.IS_REACT_ACT_ENVIRONMENT = false;
  const samples: T[] = [];
  try {
    release();
    const end = performance.now() + durationMs;
    // 負荷で rAF が間引かれても検証フレーム数を確保するため、時間と最低フレーム数の両方を満たすまで採る。
    while (performance.now() < end || samples.length < 9) { await frame(); samples.push(read()); }
  } finally { env.IS_REACT_ACT_ENVIRONMENT = previous; }
  return samples;
}

describe("TempoLane の確定直後表示（IPC遅延100ms）", () => {
  it("テンポ点の移動を確定してから反映まで、編集前の位置が1フレームも出ない", async () => {
    await act(async () => root.render(<Backend latency={100} />));
    const before = node().style.left;
    await act(async () => fire("pointerdown", 134));
    await act(async () => fire("pointermove", 300));
    const dragged = node().style.left;
    expect(dragged).not.toBe(before);
    const samples = await releaseAndSample(() => fire("pointerup", 300), () => node().style.left);
    expect(samples.length).toBeGreaterThan(8);
    expect(samples.filter(left => left === before)).toHaveLength(0);
    // バックエンドがtickへ丸めた分（1px未満）だけは動いてよいが、ドラッグ位置から離れない。
    expect(samples.every(left => Math.abs(parseFloat(left) - parseFloat(dragged)) < 1)).toBe(true);
  });

  it("BPM変更（キーボード）を確定してから反映まで、編集前の高さが1フレームも出ない", async () => {
    await act(async () => root.render(<Backend latency={100} />));
    const before = node().style.top;
    const samples = await releaseAndSample(
      () => node().dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowUp", shiftKey: true, bubbles: true })),
      () => node().style.top);
    expect(samples.length).toBeGreaterThan(8);
    expect(samples.filter(top => top === before)).toHaveLength(0);
  });

  it("確定に失敗したら保持を解除して編集前の位置へ戻る", async () => {
    await act(async () => root.render(<Backend latency={30} outcome="fail" />));
    const before = node().style.left;
    await act(async () => fire("pointerdown", 134));
    await act(async () => fire("pointermove", 300));
    await act(async () => { fire("pointerup", 300); await sleep(80); });
    expect(node().style.left).toBe(before);
  });
});
