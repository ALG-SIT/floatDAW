// @vitest-environment jsdom
// 操作レベル（かんたん/詳細）が新規MIDIトラックの既定楽器を決めることの検証。
// かんたん=ピアノ、詳細=楽器なしの空トラック（設定「既定の楽器」があればそれ）。
import React, { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import App from "./App";
import { I18nProvider } from "./i18n";
import type { DesktopState, TrackDetail } from "./types";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));
vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn(async () => () => {}) }));
vi.mock("./Timeline", () => ({ default: () => null }));
vi.mock("./components/SpectrumAnalyzer", () => ({ default: () => null }));
vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);

let root: Root;
let host: HTMLDivElement;
let project: DesktopState;
let general: Record<string, unknown>;
const calls: Array<{ command: string; args: unknown }> = [];

const track = (name: string, kind: TrackDetail["kind"] = "midi"): TrackDetail => ({ track_id: name, name, kind, mute: false, solo: false, gain_db: 0, pan: 0, effects: [], plugin_health: [], automation: [], clips: [] });
const click = async (element: Element) => { expect(element).toBeTruthy(); await act(async () => element.dispatchEvent(new MouseEvent("click", { bubbles: true }))); };
const batches = () => calls.filter(c => c.command === "apply_batch").map(c => (c.args as { batch: { commands: Array<{ kind: string; payload: Record<string, unknown> }> } }).batch.commands);

async function mount(settingsGeneral: Record<string, unknown>) {
  general = { language: "en", ...settingsGeneral };
  host = document.createElement("div"); document.body.append(host); root = createRoot(host);
  await act(async () => root.render(<I18nProvider initialLanguage="en"><App skipProjectStart /></I18nProvider>));
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 20)); });
}
const addMidiTrack = async () => {
  await click(host.querySelector('[data-testid="add-track"]')!);
  await click(document.body.querySelector('[data-testid="add-track-midi-choice"]')!);
};

beforeEach(() => {
  calls.length = 0;
  localStorage.clear();
  vi.stubGlobal("ResizeObserver", class { observe() {} disconnect() {} unobserve() {} });
  vi.stubGlobal("IntersectionObserver", class { observe() {} disconnect() {} unobserve() {} });
  vi.stubGlobal("matchMedia", () => ({ matches: false, addEventListener() {}, removeEventListener() {} }));
  HTMLElement.prototype.scrollIntoView = vi.fn();
  project = {
    project_path: "/test/mode.floatproj", revision: 0, load_notice: null, has_unsaved_changes: false,
    sample_rate: 48000, tempo_bpm: 120, tempo_changes: [], meter_segments: [], tracks: [track("A")],
    sends: [], markers: [], history: [], prior_history: [], prior_history_truncated: false, can_undo: false, can_redo: false,
    transport: { playing: false, position_sample: 0, musical: { bar: 1, beat: 1, tick: 0 }, loop_enabled: false, loop_start: 0, loop_end: 0, metronome_enabled: false, metronome_volume: 0.7 },
    backend: { state: "ready", detail: "DOM fixture", events: [], sr_mode: { is_resampled: false, device_sr: 48000, project_sr: 48000 } }, media_issues: [],
    recording: { recording: false, armed_track: null, input_source: null, input_level: 0, received_note: null, preview_frames: 0, monitor_dropped_events: 0, monitor_forward_failures: 0, dropped_samples: 0, count_in_bars: 0 },
  };
  vi.mocked(listen).mockImplementation((async () => () => {}) as never);
  vi.mocked(invoke).mockReset();
  vi.mocked(invoke).mockImplementation(async (command, args = {}) => {
    calls.push({ command, args });
    if (command === "query_state") return structuredClone(project);
    if (command === "get_plugin_catalog") return { plugins: [], status: { phase: "ready", worker_running: false, scan_id: 1, discovered: 0, stage: null, error: null, pass_index: 1, remaining_bundles: 0, stop_reason: null, catalog_revision: 1 } };
    if (command === "get_app_settings") return { general, audio: { output_device: null, sample_rate: null, buffer_size: null, default_input_device: null, metronome_volume: 0.7 }, library: { loop_folders: [] } };
    if (command === "get_loop_library_index_status") return { indexing: false, total: 0, embedded: 0, last_error: null, retry_pending: false };
    if (command === "list_drafts" || command === "get_parameter_metadata" || command === "recording_inputs" || command === "get_plugin_bus_layouts" || command === "list_loop_library" || command === "output_devices") return [];
    if (command === "apply_batch") {
      const batch = (args as { batch: { commands: Array<{ kind: string; payload: { id: string; kind: TrackDetail["kind"]; name: string } }> } }).batch;
      const next = structuredClone(project);
      for (const entry of batch.commands) if (entry.kind === "add_track") next.tracks.push({ ...track(entry.payload.name, entry.payload.kind), track_id: entry.payload.id });
      project = { ...next, revision: next.revision + 1 };
      return { opaque: true };
    }
    return null;
  });
});
afterEach(async () => { await act(async () => root.unmount()); host.remove(); vi.restoreAllMocks(); vi.unstubAllGlobals(); });

it("かんたん: 新規MIDIトラックはピアノ入りで作る", async () => {
  await mount({ terminology_mode: "friendly" });
  await addMidiTrack();
  const sent = batches();
  expect(sent).toHaveLength(1);
  expect(sent[0].map(c => c.kind)).toEqual(["add_track", "insert_effect"]);
  expect(sent[0][1].payload).toMatchObject({ plugin_id: "builtin:float.piano", at: 0 });
});

it("かんたん: 詳細用の既定の楽器が保存されていてもピアノのまま", async () => {
  await mount({ terminology_mode: "friendly", default_instrument: "float.synth" });
  await addMidiTrack();
  expect(batches()[0][1].payload).toMatchObject({ plugin_id: "builtin:float.piano" });
});

it("詳細: 既定の楽器が未設定なら楽器なしの空のMIDIトラックを作る", async () => {
  await mount({ terminology_mode: "technical" });
  await addMidiTrack();
  const sent = batches();
  expect(sent).toHaveLength(1);
  expect(sent[0]).toHaveLength(1);
  expect(sent[0][0]).toMatchObject({ kind: "add_track", payload: { kind: "midi" } });
});

it("詳細: 設定『既定の楽器』を選ぶとその楽器入りで作る", async () => {
  await mount({ terminology_mode: "technical", default_instrument: "float.synth" });
  await addMidiTrack();
  const sent = batches();
  expect(sent[0].map(c => c.kind)).toEqual(["add_track", "insert_effect"]);
  expect(sent[0][1].payload).toMatchObject({ plugin_id: "builtin:float.synth" });
});

it("詳細: 未知の楽器IDは「なし」として扱う（古い設定・手編集への備え）", async () => {
  await mount({ terminology_mode: "technical", default_instrument: "float.nonexistent" });
  await addMidiTrack();
  expect(batches()[0]).toHaveLength(1);
});
