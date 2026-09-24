// @vitest-environment jsdom
import React, { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { listen } from "@tauri-apps/api/event";
import Timeline from "./Timeline";
import { I18nProvider } from "./i18n";
import type { AutomationLane, ClipDetail, TrackDetail } from "./types";

vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn(async () => () => {}) }));
vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn(async () => null) }));
vi.mock("./WebGL2Renderer", () => ({ WebGL2Renderer: class {
  resize() {} draw() {} destroy() {} dispose() {} deletePeaks() {} updatePeaks() {}
} }));

function clip(clipId: string, start: number, len: number): ClipDetail {
  return {
    clip_id: clipId,
    placement: { type: "absolute", start },
    extent: { type: "samples", len },
    content: { type: "midi", value: { notes: [], local_start: 0, local_len: len } },
    fades: { fade_in: null, fade_out: null },
    gain_db: 0,
  };
}

function lane(id: string): AutomationLane {
  return {
    id,
    target: { instance_id: "fx", stable_slot_id: "slot", plugin_id: { backend: "builtin", id: "gain" }, param_id: id },
    timebase: "absolute_sample",
    state: { state: "active" },
    points: [],
  };
}

function track(id: string, clips: ClipDetail[], automation: AutomationLane[] = []): TrackDetail {
  return {
    track_id: id, kind: "midi", name: id, gain_db: 0, pan: 0, mute: false, solo: false,
    effects: [], plugin_health: [], automation, clips,
  };
}

let root: ReturnType<typeof createRoot>;
let host: HTMLElement;
const onSelectionChange = vi.fn();

async function render(tracks: TrackDetail[], expanded: Set<string>) {
  await act(async () => root.render(<I18nProvider><Timeline
    tracks={tracks} markers={[]}
    sampleRate={48000} tempoBpm={120} revision={0} playheadSample={0} playing={false}
    selectedClipIds={new Set()} lastSelectedClipId={null} snapMode="off"
    onSnapModeChange={() => {}} onSelectionChange={onSelectionChange} onApplyBatch={() => {}}
    onApplyInternalBatch={() => {}} onConsolidate={() => {}}
    loopEnabled={false} loopStart={0} loopEnd={0} expandedTrackIds={expanded} parameterMetadata={[]}
  /></I18nProvider>));
}

beforeEach(() => {
  onSelectionChange.mockClear();
  vi.spyOn(HTMLCanvasElement.prototype, "clientWidth", "get").mockReturnValue(1000);
  vi.spyOn(HTMLCanvasElement.prototype, "clientHeight", "get").mockReturnValue(600);
  HTMLElement.prototype.setPointerCapture = vi.fn();
  host = document.createElement("div");
  document.body.append(host);
  root = createRoot(host);
});
afterEach(async () => {
  await act(async () => root.unmount());
  document.body.innerHTML = "";
  vi.restoreAllMocks();
});

it("does not render automation lanes of a collapsed track over the next track", async () => {
  await render([track("a", [], [lane("p1"), lane("p2")]), track("b", [clip("b1", 0, 48000)])], new Set());
  // A collapsed track reserves no vertical space for its lanes, so a lane view there would
  // sit on top of track "b" and swallow its clicks (adding automation points instead).
  expect(host.querySelectorAll(".timeline-automation-layer svg")).toHaveLength(0);
});

it("renders automation lanes for an expanded track", async () => {
  await render([track("a", [], [lane("p1"), lane("p2")]), track("b", [])], new Set(["a"]));
  expect(host.querySelectorAll(".timeline-automation-layer svg")).toHaveLength(2);
});

it("rubber-band selection uses the laid-out track top below an expanded track", async () => {
  // Track "a" is expanded with two lanes: top 24, height 80 + 2*60 + 24 = 224.
  // Track "b" therefore starts at y = 248 (not 24 + 80).
  await render(
    [track("a", [], [lane("p1"), lane("p2")]), track("b", [clip("b1", 48000, 48000)])],
    new Set(["a"]),
  );
  const container = host.querySelector<HTMLElement>(".timeline-container")!;
  const pointer = (type: string, x: number, y: number) =>
    container.dispatchEvent(new MouseEvent(type, { bubbles: true, clientX: x, clientY: y }));
  await act(async () => { pointer("pointerdown", 10, 260); });
  await act(async () => { pointer("pointermove", 990, 300); });
  await act(async () => { pointer("pointerup", 990, 300); });
  const [ids] = onSelectionChange.mock.calls.at(-1)!;
  expect([...ids]).toEqual(["b1"]);
});

it("removes the drag-drop listener when unmounted before listen() resolves", async () => {
  let resolveListen: (stop: () => void) => void = () => {};
  const unlisten = vi.fn();
  vi.mocked(listen).mockImplementationOnce(() => new Promise((resolve) => { resolveListen = resolve; }));
  await render([], new Set());
  await act(async () => root.unmount());
  await act(async () => { resolveListen(unlisten); await Promise.resolve(); });
  expect(unlisten).toHaveBeenCalledTimes(1);
  root = createRoot(host);
});

it("handles a failed ruler seek instead of leaving the rejection unobserved", async () => {
  const { invoke } = await import("@tauri-apps/api/core");
  vi.mocked(invoke).mockImplementation(async (command: string) => {
    if (command === "transport_control") throw new Error("engine offline");
    return null;
  });
  const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
  try {
    await render([], new Set());
    const container = host.querySelector<HTMLElement>(".timeline-container")!;
    await act(async () => {
      container.dispatchEvent(new MouseEvent("pointerdown", { bubbles: true, clientX: 100, clientY: 10 }));
      container.dispatchEvent(new MouseEvent("pointerup", { bubbles: true, clientX: 100, clientY: 10 }));
    });
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(warn).toHaveBeenCalledWith("timeline seek failed", expect.any(Error));
  } finally {
    vi.mocked(invoke).mockImplementation(async () => null);
  }
});
