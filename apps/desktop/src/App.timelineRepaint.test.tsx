// @vitest-environment jsdom
import React, { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { invoke } from "@tauri-apps/api/core";
import App from "./App";
import { I18nProvider } from "./i18n";
import type { DesktopState, TrackDetail } from "./types";

// Issue #196: 再生位置の更新だけではタイムラインのcanvasを塗り直さない。
const draws = vi.hoisted(() => ({ count: 0, names: [] as string[], colors: {} as Record<string, string> }));
const events = vi.hoisted(() => ({ emit: (_payload: unknown) => {} }));
vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));
vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn(async (name: string, handler: (message: { payload: unknown }) => void) => {
    if (name === "float://event") events.emit = payload => handler({ payload });
    return () => {};
  }),
}));
vi.mock("./WebGL2Renderer", () => ({
  drawTimelineRuler: () => {},
  WebGL2Renderer: class {
    resize() {}
    draw(_viewport: unknown, tracks: TrackDetail[], ...rest: unknown[]) {
      draws.count++;
      draws.names = tracks.map(track => track.name);
      draws.colors = { ...(rest[6] as Record<string, string>) };
    }
    updatePeaks() {}
    deletePeaks() {}
    destroy() {}
    dispose() {}
  },
}));
vi.mock("./components/SpectrumAnalyzer", () => ({ default: () => null }));

let root: Root;
let host: HTMLDivElement;
let project: DesktopState;
let frames: Map<number, FrameRequestCallback>;
let frameId: number;

const track = (name: string, kind: TrackDetail["kind"] = "midi"): TrackDetail => ({ track_id: name, name, kind, mute: false, solo: false, gain_db: 0, pan: 0, effects: [], plugin_health: [], automation: [], clips: [] });

/** 予約済みの1フレーム分だけを流す（常駐rAFは次のフレームへ持ち越す）。 */
const flush = async () => {
  for (let pass = 0; pass < 3; pass++) {
    await act(async () => {
      const batch = [...frames.values()];
      frames.clear();
      batch.forEach(callback => callback(0));
    });
  }
};

beforeEach(async () => {
  draws.count = 0; draws.names = []; draws.colors = {};
  frames = new Map(); frameId = 0;
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  localStorage.clear();
  vi.stubGlobal("requestAnimationFrame", (callback: FrameRequestCallback) => { frames.set(++frameId, callback); return frameId; });
  vi.stubGlobal("cancelAnimationFrame", (id: number) => { frames.delete(id); });
  vi.stubGlobal("ResizeObserver", class { observe() {} disconnect() {} unobserve() {} });
  vi.stubGlobal("IntersectionObserver", class { observe() {} disconnect() {} unobserve() {} });
  vi.stubGlobal("matchMedia", () => ({ matches: false, addEventListener() {}, removeEventListener() {} }));
  HTMLElement.prototype.scrollIntoView = vi.fn();
  vi.spyOn(HTMLCanvasElement.prototype, "clientWidth", "get").mockReturnValue(1000);
  vi.spyOn(HTMLCanvasElement.prototype, "clientHeight", "get").mockReturnValue(400);
  vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(null);
  project = {
    project_path: "/test/repaint.floatproj", revision: 0, load_notice: null, has_unsaved_changes: false,
    sample_rate: 48000, tempo_bpm: 120, tempo_changes: [], meter_segments: [],
    tracks: [track("Group", "bus"), track("A"), track("B"), track("Master", "master")],
    track_groups: [{ bus: "Group", members: ["A"], collapsed: false }],
    sends: [], markers: [], history: [], prior_history: [], prior_history_truncated: false, can_undo: false, can_redo: false,
    transport: { playing: true, position_sample: 0, musical: { bar: 1, beat: 1, tick: 0 }, loop_enabled: false, loop_start: 0, loop_end: 0, metronome_enabled: false, metronome_volume: 0.7 },
    backend: { state: "ready", detail: "DOM fixture", events: [], sr_mode: { is_resampled: false, device_sr: 48000, project_sr: 48000 } }, media_issues: [],
    recording: { recording: false, armed_track: null, input_source: null, input_level: 0, received_note: null, preview_frames: 0, monitor_dropped_events: 0, monitor_forward_failures: 0, dropped_samples: 0, count_in_bars: 0 },
  };
  vi.mocked(invoke).mockReset();
  vi.mocked(invoke).mockImplementation(async (command) => {
    if (command === "query_state") return structuredClone(project);
    if (command === "get_plugin_catalog") return { plugins: [], status: { phase: "ready", worker_running: false, scan_id: 1, discovered: 0, stage: null, error: null, pass_index: 1, remaining_bundles: 0, stop_reason: null, catalog_revision: 1 } };
    if (command === "get_app_settings") return { general: { language: "en", terminology_mode: "friendly" }, audio: { output_device: null, sample_rate: null, buffer_size: null, default_input_device: null, metronome_volume: 0.7 }, library: { loop_folders: [] } };
    if (command === "get_loop_library_index_status") return { indexing: false, total: 0, embedded: 0, last_error: null, retry_pending: false };
    if (command === "list_drafts" || command === "get_parameter_metadata" || command === "recording_inputs" || command === "get_plugin_bus_layouts" || command === "list_loop_library" || command === "output_devices") return [];
    return null;
  });
  host = document.createElement("div"); document.body.append(host); root = createRoot(host);
  await act(async () => root.render(<I18nProvider initialLanguage="en"><App skipProjectStart /></I18nProvider>));
  await flush();
});
afterEach(async () => { await act(async () => root.unmount()); host.remove(); vi.restoreAllMocks(); vi.unstubAllGlobals(); });

/** バックエンド側の編集を、本番と同じrevisionイベント経由で画面へ届ける。 */
const commit = async (edit: (next: DesktopState) => void) => {
  const next = structuredClone(project);
  edit(next);
  project = { ...next, revision: project.revision + 1 };
  await act(async () => { events.emit({ type: "revision", revision: project.revision }); });
  await flush();
};

const position = async (position_sample: number) => {
  await act(async () => { events.emit({ type: "transport", transport: { ...project.transport, position_sample } }); });
  await flush();
};

it("does not repaint the timeline canvas for playback position updates", async () => {
  expect(draws.names).toEqual(["Group", "A", "B", "Master"]);
  const before = draws.count;
  const playhead = () => host.querySelector<HTMLElement>(".timeline-playhead")!.style.left;
  const start = playhead();
  for (let step = 1; step <= 30; step++) await position(step * 3200);
  // 位置の更新が画面に届いていること（再生ヘッドは動く）と、canvasは塗り直さないこと。
  expect(playhead()).not.toBe(start);
  expect(draws.count).toBe(before);
});

it.each<[string, (next: DesktopState) => void, string[]]>([
  ["group collapse", next => { next.track_groups![0]!.collapsed = true; }, ["Group", "B", "Master"]],
  ["track reorder", next => { next.tracks = [next.tracks[2]!, next.tracks[0]!, next.tracks[1]!, next.tracks[3]!]; }, ["B", "Group", "A", "Master"]],
  ["volume change", next => { next.tracks[1]!.gain_db = -6; }, ["Group", "A", "B", "Master"]],
  ["clip edit", next => { next.tracks[1]!.clips = [{ clip_id: "c1", placement: { type: "musical", start: 0 }, fades: { fade_in: 0, fade_out: 0 }, gain_db: 0, content: { type: "midi", value: { notes: [], events: [] } }, extent: { type: "musical", start: 0, length: 960_000 } } as unknown as TrackDetail["clips"][number]]; }, ["Group", "A", "B", "Master"]],
])("still repaints the timeline canvas after a %s", async (_name, edit, names) => {
  await position(3200);
  const before = draws.count;
  await commit(edit);
  expect(draws.count).toBeGreaterThan(before);
  expect(draws.names).toEqual(names);
});

it("still repaints the timeline canvas after a track color change", async () => {
  await position(3200);
  const before = draws.count;
  const click = async (element: Element) => { await act(async () => element.dispatchEvent(new MouseEvent("click", { bubbles: true }))); };
  await click(host.querySelector(".track-color-chip")!);
  const swatch = document.body.querySelectorAll<HTMLButtonElement>(".track-color-palette button")[3]!;
  await click(swatch);
  await flush();
  expect(draws.count).toBeGreaterThan(before);
  expect(Object.keys(draws.colors)).toEqual(["Group"]);
});
