// @vitest-environment jsdom
// 確定直後に編集前の状態が見えないこと（遅延付きIPC）と、ノート入力のドラッグ閾値の検証。
import { act, useState } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import { DEFAULT_NOTE_LEN, PianoRoll, TICKS_PER_QUARTER } from "./PianoRoll";
import { I18nProvider } from "./i18n";
import { DRAW_DRAG_THRESHOLD_PX } from "./noteDrawGesture";
import type { Batch, ClipDetail, MidiNote } from "./types";

afterEach(() => { document.body.innerHTML = ""; globalThis.localStorage?.clear?.(); });

const sleep = (ms: number) => new Promise(resolve => setTimeout(resolve, ms));
const frame = () => new Promise<void>(resolve => requestAnimationFrame(() => resolve()));

function makeMidiClip(notes: MidiNote[]): ClipDetail {
  return {
    clip_id: "clip-1",
    placement: { type: "musical", start: 0 },
    extent: { type: "musical", len: TICKS_PER_QUARTER * 16 },
    content: { type: "midi", value: { notes, events: [], local_start: 0, local_len: TICKS_PER_QUARTER * 16 } },
    fades: { fade_in: null, fade_out: null },
    gain_db: 0,
  };
}

/** 反映を`latency`ms遅らせてからコマンドを解釈し、propsを更新する疑似バックエンド。 */
function interpret(notes: MidiNote[], batch: Batch): MidiNote[] {
  let next = notes;
  for (const command of batch.commands) {
    const payload = command.payload as { notes?: MidiNote[]; from?: MidiNote[]; start?: number; len?: number };
    const from = payload.from?.[0];
    const same = (a: MidiNote, b?: MidiNote) => !!b && a.start === b.start && a.key === b.key && a.len === b.len;
    if (command.kind === "add_notes") next = [...next, ...(payload.notes ?? [])];
    else if (command.kind === "move_notes") next = next.map(n => same(n, from) ? { ...n, start: payload.start! } : n);
    else if (command.kind === "resize_notes") next = next.map(n => same(n, from) ? { ...n, len: payload.len! } : n);
  }
  return next;
}

function Backend({ initial, latency, onBatch }: {
  initial: MidiNote[]; latency: number; onBatch: (batch: Batch) => void;
}) {
  const [notes, setNotes] = useState(initial);
  return (
    <I18nProvider initialLanguage="en">
      <PianoRoll
        clip={makeMidiClip(notes)} busy={false} playheadSample={0} playing={false}
        sampleRate={48_000} tempoBpm={120} tempoChanges={[]} snapMode="off" onSnapModeChange={() => {}}
        onApplyBatch={async (batch: Batch) => {
          onBatch(batch);
          await sleep(latency);
          setNotes(current => interpret(current, batch));
          return true;
        }}
      />
    </I18nProvider>
  );
}

function mount(props: Parameters<typeof Backend>[0]) {
  const host = document.createElement("div");
  document.body.append(host);
  const root = createRoot(host);
  return { host, root, render: () => act(async () => root.render(<Backend {...props} />)) };
}

const mouse = (type: string, clientX: number, clientY: number, buttons = 0) =>
  new MouseEvent(type, { bubbles: true, button: 0, buttons, detail: 1, clientX, clientY });

/** rAFごとに全ノートの寸法を採取する（actの外でReactを自然に描画させる）。 */
async function sampleFrames(host: HTMLElement, durationMs: number) {
  const samples: { left: string; width: string; top: string }[][] = [];
  const end = performance.now() + durationMs;
  // 負荷で rAF が間引かれても検証フレーム数を確保するため、時間と最低フレーム数の両方を満たすまで採る。
  while (performance.now() < end || samples.length < 9) {
    await frame();
    samples.push(Array.from(host.querySelectorAll<HTMLElement>(".grid-note"))
      .map(note => ({ left: note.style.left, width: note.style.width, top: note.style.top })));
  }
  return samples;
}

async function outsideAct<T>(run: () => Promise<T> | T): Promise<T> {
  const env = globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean };
  const previous = env.IS_REACT_ACT_ENVIRONMENT;
  env.IS_REACT_ACT_ENVIRONMENT = false;
  try { return await run(); } finally { env.IS_REACT_ACT_ENVIRONMENT = previous; }
}

describe("ピアノロールの確定直後表示（IPC遅延100ms）", () => {
  it.each(["move", "resize"] as const)("%s を確定してから反映まで、編集前の寸法が1フレームも出ない", async (gesture) => {
    const original: MidiNote = { start: 0, len: DEFAULT_NOTE_LEN, key: 100, velocity: 96 };
    const view = mount({ initial: [original], latency: 100, onBatch: vi.fn() });
    await view.render();
    await act(async () => view.host.querySelector<HTMLButtonElement>(".piano-tool-selector button")!.click());
    const grid = view.host.querySelector<HTMLElement>(".grid-notes-area")!;
    const note = view.host.querySelector<HTMLElement>(".grid-note")!;
    const before = { left: note.style.left, width: note.style.width, top: note.style.top };
    const startX = Number.parseFloat(before.left) + (gesture === "move" ? 8 : Number.parseFloat(before.width) - 2);
    const startY = Number.parseFloat(before.top) + 8;
    await act(async () => grid.dispatchEvent(mouse("mousedown", startX, startY)));
    await act(async () => grid.dispatchEvent(mouse("mousemove", startX + 40, startY, 1)));
    const dragging = view.host.querySelector<HTMLElement>(".grid-note")!;
    const dragged = { left: dragging.style.left, width: dragging.style.width, top: dragging.style.top };
    expect(dragged).not.toEqual(before);
    const samples = await outsideAct(async () => {
      grid.dispatchEvent(mouse("mouseup", startX + 40, startY));
      return sampleFrames(view.host, 300);
    });
    // 確定直後（反映待ちの100ms）も反映後も、毎フレーム1個のノートが確定後の寸法のまま。
    expect(samples.length).toBeGreaterThan(8);
    for (const frameNotes of samples) {
      expect(frameNotes).toHaveLength(1);
      expect(frameNotes[0]).toEqual(dragged);
    }
    await act(async () => view.root.unmount());
  });

  it("ベロシティを確定してから反映まで、バーの高さが編集前に戻らない", async () => {
    const original: MidiNote = { start: 0, len: DEFAULT_NOTE_LEN, key: 60, velocity: 72 };
    const view = mount({ initial: [original], latency: 100, onBatch: vi.fn() });
    await view.render();
    const wrapper = view.host.querySelector<HTMLElement>(".velocity-timeline-wrapper")!;
    Object.defineProperty(wrapper, "getBoundingClientRect", { value: () => ({ left: 0, top: 0, right: 900, bottom: 100, width: 900, height: 100, x: 0, y: 0, toJSON() {} }) });
    await act(async () => wrapper.dispatchEvent(mouse("mousedown", 0, 40)));
    await act(async () => wrapper.dispatchEvent(mouse("mousemove", 0, 10, 1)));
    const dragHeight = view.host.querySelector<HTMLElement>(".velocity-bar")!.style.height;
    expect(dragHeight).not.toBe(`${(72 / 127) * 100}%`);
    const heights: string[] = [];
    await outsideAct(async () => {
      wrapper.dispatchEvent(mouse("mouseup", 0, 10));
      const end = performance.now() + 60;
      while (performance.now() < end || heights.length < 3) {
        await frame();
        heights.push(view.host.querySelector<HTMLElement>(".velocity-bar")!.style.height);
      }
    });
    expect(heights.length).toBeGreaterThan(2);
    expect(heights.every(height => height === dragHeight)).toBe(true);
    await sleep(120);
    await act(async () => view.root.unmount());
  });
});

describe("ノート入力のドラッグ閾値", () => {
  const press = async (host: HTMLElement, x: number, moves: number[]) => {
    const grid = host.querySelector<HTMLElement>(".grid-notes-area")!;
    await act(async () => grid.dispatchEvent(mouse("mousedown", x, 500)));
    const afterPress = host.querySelectorAll(".grid-note").length;
    for (const dx of moves) await act(async () => grid.dispatchEvent(mouse("mousemove", x + dx, 500, 1)));
    const afterMoves = host.querySelectorAll(".grid-note").length;
    return { grid, afterPress, afterMoves };
  };

  it("押しただけでは前回の長さのプレビューを出さない", async () => {
    const batches: Batch[] = [];
    const view = mount({ initial: [], latency: 0, onBatch: batch => batches.push(batch) });
    await view.render();
    const { afterPress } = await press(view.host, 500, []);
    expect(afterPress).toBe(0);
    await act(async () => view.root.unmount());
  });

  it(`閾値(${DRAW_DRAG_THRESHOLD_PX}px)内の1px移動でも縮まず、離すと前回の長さで置く`, async () => {
    const batches: Batch[] = [];
    const view = mount({ initial: [], latency: 0, onBatch: batch => batches.push(batch) });
    await view.render();
    const { grid, afterMoves } = await press(view.host, 500, [1, 3]);
    expect(afterMoves).toBe(0);
    await act(async () => grid.dispatchEvent(mouse("mouseup", 503, 500)));
    const command = batches[0].commands[0];
    expect(command.kind).toBe("add_notes");
    const notes = (command.payload as { notes: MidiNote[] }).notes;
    expect(notes).toHaveLength(1);
    expect(notes[0].len).toBe(DEFAULT_NOTE_LEN);
    await act(async () => view.root.unmount());
  });

  it("閾値を超えて動かすと長さ指定になり、ドラッグ中のノートが現れる", async () => {
    const batches: Batch[] = [];
    const view = mount({ initial: [], latency: 0, onBatch: batch => batches.push(batch) });
    await view.render();
    const { grid, afterMoves } = await press(view.host, 500, [DRAW_DRAG_THRESHOLD_PX, 200]);
    expect(afterMoves).toBe(1);
    await act(async () => grid.dispatchEvent(mouse("mouseup", 700, 500)));
    const notes = (batches[0].commands[0].payload as { notes: MidiNote[] }).notes;
    expect(notes[0].len).toBeGreaterThan(DEFAULT_NOTE_LEN);
    await act(async () => view.root.unmount());
  });

  it("一度閾値を超えたら、戻しても長さ指定のまま", async () => {
    const batches: Batch[] = [];
    const view = mount({ initial: [], latency: 0, onBatch: batch => batches.push(batch) });
    await view.render();
    const { grid, afterMoves } = await press(view.host, 500, [100, 2]);
    expect(afterMoves).toBe(1);
    await act(async () => grid.dispatchEvent(mouse("mouseup", 502, 500)));
    expect(batches).toHaveLength(1);
    await act(async () => view.root.unmount());
  });
});
