// @vitest-environment jsdom
import React, { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { FileDropPreview } from "./components/FileDropPreview";
import { subscribeFileDrag } from "./fileDrop";
import { useTrackSelection } from "./trackSelection";
import type { ClipDetail, TrackDetail } from "./types";

const native = vi.hoisted(() => ({ listen: vi.fn() }));
vi.mock("@tauri-apps/api/webview", () => ({ getCurrentWebview: () => ({ onDragDropEvent: native.listen }) }));
const track = (id: string, clips: ClipDetail[] = []): TrackDetail => ({
  track_id: id, name: id, kind: "audio", gain_db: 0, pan: 0, mute: false, solo: false,
  effects: [], plugin_health: [], automation: [], clips,
});
let host: HTMLDivElement;
let root: ReturnType<typeof createRoot>;
beforeEach(() => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  host = document.createElement("div");
  root = createRoot(host);
  native.listen.mockReset().mockResolvedValue(() => {});
});
afterEach(() => {
  act(() => root.unmount());
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

it.each([ ["MacIntel", 1, 850], ["MacIntel", 2, 850], ["Win32", 2, 1700] ] as const)(
  "%s at %ix converts native enter, over and drop exactly once", async (platform, dpr, x) => {
    vi.spyOn(navigator, "platform", "get").mockReturnValue(platform);
    vi.stubGlobal("devicePixelRatio", dpr);
    const receive = vi.fn();
    await subscribeFileDrag(receive);
    for (const type of ["enter", "over", "drop"]) {
      native.listen.mock.calls[0][0]({ payload: { type, paths: ["Basso.aiff"], position: { x, y: x / 2 } } });
      expect(receive).toHaveBeenLastCalledWith(expect.objectContaining({ type, x: 850, y: 425 }));
    }
  },
);

it("retains selection on a rejected move and focuses only the committed owner, including Undo", () => {
  const clip: ClipDetail = {
    clip_id: "bass", placement: { type: "absolute", start: 0 }, extent: { type: "samples", len: 10 },
    content: { type: "audio", value: { media_id: "a", source_start: 0, source_len: 10, stretch: { type: "none" } } },
    fades: { fade_in: null, fade_out: null }, gain_db: 0,
  };
  let selection: ReturnType<typeof useTrackSelection>;
  function Probe({ moved }: { moved: boolean }) {
    selection = useTrackSelection([track("A", moved ? [] : [clip]), track("B", moved ? [clip] : [])], "song", "bass");
    return null;
  }
  act(() => root.render(<Probe moved={false} />));
  act(() => selection.focus("B"));
  act(() => selection.select("A", { metaKey: true, shiftKey: false, ctrlKey: false }, ["A", "B"]));
  act(() => root.render(<Probe moved={false} />));
  expect(selection!.active).toBe("A");
  expect(selection!.ids).toEqual(new Set(["B", "A"]));
  act(() => root.render(<Probe moved />));
  expect(selection!).toMatchObject({ active: "B", anchor: "B", ids: new Set(["B"]) });
  act(() => root.render(<Probe moved={false} />));
  expect(selection!).toMatchObject({ active: "A", ids: new Set(["A"]) });
});

it.each([1, 2])("previews and imports the same snapped sample and compatible lane on Mac at %ix", async dpr => {
  vi.spyOn(navigator, "platform", "get").mockReturnValue("MacIntel");
  vi.stubGlobal("devicePixelRatio", dpr);
  const container = document.createElement("div");
  Object.defineProperty(container, "offsetWidth", { value: 800 });
  container.getBoundingClientRect = () => new DOMRect(225, 100, 1000, 600);
  Object.defineProperty(document, "elementFromPoint", { configurable: true, value: (x: number) => x < 225 ? null : container });
  const onDrop = vi.fn();
  await act(async () => root.render(<FileDropPreview containerRef={{ current: container }}
    tracks={[track("Audio 3"), { ...track("Keys"), kind: "midi" }]}
    trackLayouts={[{ trackId: "Audio 3", top: 48, height: 160 }, { trackId: "Keys", top: 208, height: 80 }]}
    view={{ startSample: 1000, samplesPerPixel: 10 }} laneHeight={80} rulerHeight={48}
    quantize={sample => Math.round(sample / 100) * 100} playheadSample={400} onDroppedFiles={onDrop} />));
  const emit = (type: string, x: number, y: number, paths?: string[]) => act(() => {
    native.listen.mock.calls[0][0]({ payload: { type, position: { x, y }, paths } });
  });
  const paths = ["/music/keys.mid", "/music/Basso.aiff"];
  emit("enter", 600, 400, paths);
  expect(host.textContent).toContain("Keys · keys.mid");
  emit("over", 854, 200);
  expect(host.textContent).toContain("Audio 3 · Basso.aiff");
  expect(host.querySelector<HTMLElement>(".timeline-drop-target")?.style.top).toBe("48px");
  expect(host.querySelector<HTMLElement>("span")?.style.left).toBe("500px");
  emit("drop", 854, 200, paths);
  expect(onDrop).toHaveBeenLastCalledWith(paths, "Audio 3", 6000);
  expect(host.childElementCount).toBe(0);
  emit("enter", 854, 400, [paths[1]]);
  expect(host.querySelector<HTMLElement>(".timeline-drop-target")?.style.top).toBe("288px");
  emit("leave", 0, 0);
  expect(host.childElementCount).toBe(0);
  emit("drop", 854, 400, [paths[0]]);
  expect(onDrop).toHaveBeenLastCalledWith([paths[0]], "Keys", 6000);
  emit("drop", 100, 200, paths);
  expect(onDrop).toHaveBeenLastCalledWith(paths, null, 400);
  Reflect.deleteProperty(document, "elementFromPoint");
});
