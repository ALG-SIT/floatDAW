// @vitest-environment jsdom
import React, { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import Timeline from "./Timeline";
import { I18nProvider } from "./i18n";

const draws = vi.hoisted(() => ({ count: 0, resizes: 0 }));
vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn(async () => () => {}) }));
vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn(async () => null) }));
vi.mock("./WebGL2Renderer", () => ({
  drawTimelineRuler: () => {},
  WebGL2Renderer: class {
    resize() { draws.resizes++; }
    draw() { draws.count++; }
    destroy() {}
    dispose() {}
  },
}));

let root: ReturnType<typeof createRoot>;
const observers: Array<{ callback: ResizeObserverCallback; targets: Element[] }> = [];
const frames: FrameRequestCallback[] = [];

beforeEach(() => {
  draws.count = 0; draws.resizes = 0; observers.length = 0; frames.length = 0;
  vi.stubGlobal("ResizeObserver", class {
    entry = { callback: undefined as unknown as ResizeObserverCallback, targets: [] as Element[] };
    constructor(callback: ResizeObserverCallback) { this.entry.callback = callback; observers.push(this.entry); }
    observe(target: Element) { this.entry.targets.push(target); }
    unobserve() {}
    disconnect() { this.entry.targets.length = 0; }
  });
  vi.stubGlobal("requestAnimationFrame", (callback: FrameRequestCallback) => frames.push(callback));
  vi.stubGlobal("cancelAnimationFrame", () => {});
  vi.spyOn(HTMLCanvasElement.prototype, "clientWidth", "get").mockReturnValue(1000);
  vi.spyOn(HTMLCanvasElement.prototype, "clientHeight", "get").mockReturnValue(200);
});
afterEach(async () => { await act(async () => root.unmount()); document.body.innerHTML = ""; vi.restoreAllMocks(); vi.unstubAllGlobals(); });

it("redraws the timeline canvas in the same frame as a resize, not one frame later", async () => {
  const host = document.createElement("div"); document.body.append(host);
  root = createRoot(host);
  await act(async () => root.render(<I18nProvider><Timeline
    tracks={[]} markers={[]} sampleRate={48000} tempoBpm={120} revision={0} playheadSample={0} playing={false}
    selectedClipIds={new Set()} lastSelectedClipId={null} snapMode="off"
    onSnapModeChange={() => {}} onSelectionChange={() => {}} onApplyBatch={() => {}}
    onApplyInternalBatch={() => {}} onConsolidate={() => {}}
    loopEnabled={false} loopStart={0} loopEnd={0} expandedTrackIds={new Set()} parameterMetadata={[]}
  /></I18nProvider>));
  // 初回描画を流す。
  await act(async () => { while (frames.length) frames.shift()!(0); });
  const canvas = host.querySelector("canvas")!;
  const observer = observers.find(entry => entry.targets.includes(canvas));
  expect(observer, "the timeline canvas is observed").toBeDefined();

  const before = draws.count;
  vi.spyOn(HTMLCanvasElement.prototype, "clientHeight", "get").mockReturnValue(420);
  // ResizeObserver のコールバックは同じフレームのレイアウト直後・描画前に走る。
  // 古いビットマップが伸縮した絵のまま描画されないよう、ここで同期的に描き直す。
  observer!.callback([], {} as ResizeObserver);
  expect(draws.count).toBe(before + 1);
});
