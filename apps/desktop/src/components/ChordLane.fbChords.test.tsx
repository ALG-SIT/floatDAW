// @vitest-environment jsdom

import React, { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Harmony } from "../types";
import { TICKS_PER_QUARTER } from "../harmony";
import { clearChordClipboard } from "../chordClipboard";
import type { ChordDropTrack } from "../chordDropTarget";
import { ChordLane } from "./ChordLane";

// @ts-expect-error React act support is enabled by the jsdom test environment.
globalThis.IS_REACT_ACT_ENVIRONMENT = true;

const BAR = 4 * TICKS_PER_QUARTER;
const PX = 100 / BAR; // 100 px per bar
const harmony: Harmony = {
  key_signatures: [{ id: "k", position: 0, tonic: 0, mode: "major" }],
  chords: [
    { id: "c", start: 0, length: BAR, symbol: { root: 0, quality: "major" } },
    { id: "am", start: 2 * BAR, length: BAR, symbol: { root: 9, quality: "minor" } },
  ],
};
const t = (key: string, vars?: Record<string, string | number>) => (vars?.name ? `${key}:${vars.name}` : key);
type Props = React.ComponentProps<typeof ChordLane>;
const midiTrack: ChordDropTrack = { trackId: "keys", kind: "midi", left: 0, right: 800, top: 200, height: 40 };

describe("ChordLane: 確定後の保持・コピペ・MIDIへドラッグ", () => {
  let container: HTMLDivElement;
  let root: ReturnType<typeof createRoot>;
  beforeEach(() => {
    clearChordClipboard();
    container = document.createElement("div");
    document.body.appendChild(container);
    root = createRoot(container);
    HTMLElement.prototype.setPointerCapture = () => undefined;
    vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (this: HTMLElement) {
      const left = parseFloat(this.style.left) || 0;
      const width = parseFloat(this.style.width) || 0;
      return { left, right: left + width, top: 0, bottom: 28, width, height: 28, x: left, y: 0, toJSON: () => ({}) } as DOMRect;
    });
  });
  afterEach(async () => {
    await act(async () => root.unmount());
    container.remove();
    document.body.querySelectorAll(".chord-drop-preview, .chord-lane-menu").forEach(node => node.remove());
    vi.restoreAllMocks();
  });

  const handlersFor = () => ({ onUpsertChord: vi.fn(), onDeleteChord: vi.fn(), onUpsertKey: vi.fn(), onDeleteKey: vi.fn(), onAudition: vi.fn(), onChordToMidi: vi.fn() });
  const renderLane = async (props: Partial<Props> = {}, h: Harmony = harmony) => {
    const handlers = handlersFor();
    const element = (extra: Partial<Props>) => (
      <ChordLane harmony={h} startTick={0} endTick={8 * BAR} width={800}
        tickToX={tick => tick * PX} xToTick={x => x / PX}
        snapTick={tick => Math.round(tick / BAR) * BAR}
        barStartAt={tick => Math.floor(tick / BAR) * BAR} barLengthAt={() => BAR}
        t={t as Props["t"]} {...handlers} {...props} {...extra} />
    );
    await act(async () => root.render(element({})));
    return { handlers, rerender: (next: Harmony, extra: Partial<Props> = {}) => act(async () => root.render(
      <ChordLane harmony={next} startTick={0} endTick={8 * BAR} width={800}
        tickToX={tick => tick * PX} xToTick={x => x / PX}
        snapTick={tick => Math.round(tick / BAR) * BAR}
        barStartAt={tick => Math.floor(tick / BAR) * BAR} barLengthAt={() => BAR}
        t={t as Props["t"]} {...handlers} {...props} {...extra} />)) };
  };
  const blocks = () => [...container.querySelectorAll<HTMLElement>(".chord-block")];
  const lane = () => container.querySelector<HTMLElement>(".chord-lane")!;
  const pointer = (type: string, target: Element, clientX: number, clientY = 0) =>
    target.dispatchEvent(new PointerEvent(type, { bubbles: true, cancelable: true, clientX, clientY, button: 0, pointerId: 1 }));
  const key = (k: string, mod = true) => act(async () => {
    lane().dispatchEvent(new KeyboardEvent("keydown", { key: k, metaKey: mod, bubbles: true, cancelable: true }));
  });
  const raf = () => new Promise<void>(resolve => requestAnimationFrame(() => resolve()));

  it("長さ変更を確定した後、反映が届くまで毎フレーム確定後の幅を保つ（元の幅に戻らない）", async () => {
    let resolveSend!: (value: boolean) => void;
    const send = new Promise<boolean>(resolve => { resolveSend = resolve; });
    const { handlers, rerender } = await renderLane();
    handlers.onUpsertChord.mockReturnValue(send);
    const block = blocks()[0];
    await act(async () => pointer("pointerdown", block, 97));
    await act(async () => pointer("pointermove", block, 197));
    await act(async () => pointer("pointerup", block, 197));
    expect(handlers.onUpsertChord).toHaveBeenCalledTimes(1);

    const widths: string[] = [];
    const sample = async () => { await act(async () => { await raf(); }); widths.push(blocks()[0].style.width); };
    for (let i = 0; i < 4; i++) await sample();
    await act(async () => resolveSend(true)); // 送信は完了したが、まだ状態は届いていない
    for (let i = 0; i < 4; i++) await sample();
    const updated: Harmony = { ...harmony, chords: [{ ...harmony.chords[0], length: 2 * BAR }, harmony.chords[1]] };
    await rerender(updated);
    for (let i = 0; i < 4; i++) await sample();
    // 元の幅（99px = 100px − 1px のすき間）は一度も出ない。
    expect(widths.every(width => width === "199px")).toBe(true);
    expect(widths).toHaveLength(12);
  });

  it("確定が失敗したら元の表示へ戻る", async () => {
    const { handlers } = await renderLane();
    handlers.onUpsertChord.mockReturnValue(Promise.resolve(false));
    const block = blocks()[0];
    await act(async () => pointer("pointerdown", block, 97));
    await act(async () => pointer("pointermove", block, 197));
    await act(async () => pointer("pointerup", block, 197));
    await act(async () => { await raf(); });
    expect(blocks()[0].style.width).toBe("99px");
  });

  it("⌘C・⌘Vでコードを貼る: 新しいUUID、グリッド位置、重複位置では貼らない", async () => {
    const { handlers } = await renderLane();
    await act(async () => { pointer("pointerdown", blocks()[0], 50); pointer("pointerup", blocks()[0], 50); });
    await key("c");
    await act(async () => { pointer("pointermove", blocks()[0], 420); });
    await key("v");
    expect(handlers.onUpsertChord).toHaveBeenCalledTimes(1);
    const [pasted, label] = handlers.onUpsertChord.mock.calls[0];
    expect(pasted).toMatchObject({ start: 4 * BAR, length: BAR, symbol: { root: 0, quality: "major" } });
    expect(pasted.id).not.toBe("c");
    expect(label).toBe("chords.cmdAdd");
    // 既存コード（Am）の上には貼らない。
    await act(async () => { pointer("pointermove", blocks()[0], 210); });
    await key("v");
    expect(handlers.onUpsertChord).toHaveBeenCalledTimes(1);
  });

  it("次のコードにぶつかるときは手前までに縮めて貼り、元は変えない", async () => {
    const { handlers } = await renderLane({ snapTick: tick => Math.round(tick / TICKS_PER_QUARTER) * TICKS_PER_QUARTER });
    await act(async () => { pointer("pointerdown", blocks()[0], 50); pointer("pointerup", blocks()[0], 50); });
    await key("c");
    await act(async () => { pointer("pointermove", blocks()[0], 150); }); // 1.5小節 → 6拍目
    await key("v");
    expect(handlers.onUpsertChord.mock.calls[0][0]).toMatchObject({ start: 6 * TICKS_PER_QUARTER, length: 2 * TICKS_PER_QUARTER });
  });

  it("キーも選択して ⌘C・⌘V で小節頭に貼る。同じ位置には貼らない", async () => {
    const { handlers } = await renderLane();
    const flag = container.querySelector<HTMLElement>(".key-flag")!;
    await act(async () => { pointer("pointerdown", flag, 5); });
    await key("c");
    await act(async () => { pointer("pointermove", blocks()[0], 450); });
    await key("v");
    expect(handlers.onUpsertKey).toHaveBeenCalledTimes(1);
    const pasted = handlers.onUpsertKey.mock.calls[0][0];
    expect(pasted).toMatchObject({ position: 4 * BAR, tonic: 0, mode: "major" });
    expect(pasted.id).not.toBe("k");
    await act(async () => { pointer("pointermove", blocks()[0], 30); });
    await key("v");
    expect(handlers.onUpsertKey).toHaveBeenCalledTimes(1);
  });

  it("右クリックのメニューから、コードをコピーして背景メニューで貼れる", async () => {
    const { handlers } = await renderLane();
    await act(async () => { blocks()[0].dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true, clientX: 50, clientY: 10 })); });
    const menuButton = (label: string) => [...document.querySelectorAll<HTMLButtonElement>(".chord-lane-menu button")].find(button => button.textContent === label);
    await act(async () => { menuButton("fbChords.copy")!.click(); });
    await act(async () => { lane().dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true, clientX: 640, clientY: 30 })); });
    expect(menuButton("fbChords.paste")!.disabled).toBe(false);
    await act(async () => { menuButton("fbChords.paste")!.click(); });
    expect(handlers.onUpsertChord.mock.calls[0][0]).toMatchObject({ start: 6 * BAR, length: BAR });
  });

  it("何もコピーしていなければ貼り付けは無効", async () => {
    await renderLane();
    await act(async () => { lane().dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true, clientX: 650, clientY: 30 })); });
    const paste = [...document.querySelectorAll<HTMLButtonElement>(".chord-lane-menu button")].find(button => button.textContent === "fbChords.paste")!;
    expect(paste.disabled).toBe(true);
  });

  it("MIDIトラックへドラッグ中は半透明プレビューを出し、離すとそのコードのリージョンを作る（元は動かさない）", async () => {
    const { handlers } = await renderLane({ trackAt: () => midiTrack });
    const block = blocks()[0];
    await act(async () => pointer("pointerdown", block, 50));
    await act(async () => pointer("pointermove", block, 160, 220));
    const preview = document.querySelector<HTMLElement>(".chord-drop-preview");
    expect(preview).not.toBeNull();
    expect(preview!.style.top).toBe("200px");
    expect(preview!.style.width).toBe("100px");
    expect(blocks()[0].style.left).toBe("0px"); // 元のコードは動かない
    await act(async () => pointer("pointerup", block, 160, 220));
    expect(handlers.onChordToMidi).toHaveBeenCalledTimes(1);
    expect(handlers.onChordToMidi.mock.calls[0][0]).toMatchObject({ id: "c", start: BAR, length: BAR });
    expect(handlers.onChordToMidi.mock.calls[0][1]).toBe("keys");
    expect(handlers.onUpsertChord).not.toHaveBeenCalled();
    expect(document.querySelector(".chord-drop-preview")).toBeNull();
  });

  it("真下へだけドラッグしても、同じ開始位置でMIDIリージョンを作る", async () => {
    const { handlers } = await renderLane({ trackAt: () => midiTrack });
    const block = blocks()[0];
    await act(async () => pointer("pointerdown", block, 50));
    await act(async () => pointer("pointermove", block, 50, 220));
    expect(document.querySelector(".chord-drop-preview")).not.toBeNull();
    await act(async () => pointer("pointerup", block, 50, 220));
    expect(handlers.onChordToMidi).toHaveBeenCalledTimes(1);
    expect(handlers.onChordToMidi.mock.calls[0][0]).toMatchObject({ id: "c", start: 0, length: BAR });
    expect(handlers.onUpsertChord).not.toHaveBeenCalled();
  });

  it("MIDI以外のトラックや何もない場所では何もしない", async () => {
    const audio = { ...midiTrack, kind: "audio" };
    for (const target of [audio, null]) {
      const { handlers } = await renderLane({ trackAt: () => target });
      const block = blocks()[0];
      await act(async () => pointer("pointerdown", block, 50));
      await act(async () => pointer("pointermove", block, 160, 220));
      expect(document.querySelector(".chord-drop-preview")).toBeNull();
      await act(async () => pointer("pointerup", block, 160, 220));
      expect(handlers.onChordToMidi).not.toHaveBeenCalled();
      expect(handlers.onUpsertChord).not.toHaveBeenCalled();
    }
  });
});
