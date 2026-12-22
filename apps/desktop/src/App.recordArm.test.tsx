// @vitest-environment jsdom
import React, { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { invoke } from "@tauri-apps/api/core";
import App from "./App";
import { I18nProvider } from "./i18n";
import type { DesktopState, TrackDetail } from "./types";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));
vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn(async () => () => {}) }));
// Drawing is outside this DOM/IPC integration test; the actual Timeline gesture
// suite and Chromium regression cover their respective rendering surfaces.
vi.mock("./Timeline", () => ({ default: () => null }));
vi.mock("./components/SpectrumAnalyzer", () => ({ default: () => null }));
vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
let root: Root;
let host: HTMLDivElement;
let project: DesktopState;
const edits: Array<{ command: string; args: Record<string, unknown> }> = [];
const track = (name: string, kind: TrackDetail["kind"] = "midi"): TrackDetail => ({ track_id: name, name, kind, mute: name === "B", solo: false, gain_db: 0, pan: 0, effects: [], plugin_health: [], automation: [], clips: [] });

beforeEach(async () => {
  edits.length = 0;
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  localStorage.clear();
  vi.stubGlobal("ResizeObserver", class { observe() {} disconnect() {} unobserve() {} });
  vi.stubGlobal("IntersectionObserver", class { observe() {} disconnect() {} unobserve() {} });
  vi.stubGlobal("matchMedia", () => ({ matches: false, addEventListener() {}, removeEventListener() {} }));
  HTMLElement.prototype.scrollIntoView = vi.fn();
  project = {
    project_path: "/test/tracks.floatproj", revision: 3, save_status_sequence: 7, load_notice: null, has_unsaved_changes: false,
    sample_rate: 48000, tempo_bpm: 120, tempo_changes: [], meter_segments: [], tracks: [track("Audio", "audio"), track("MIDI"), track("Master", "master")],
    sends: [], markers: [], history: [], prior_history: [], prior_history_truncated: false, can_undo: false, can_redo: false,
    transport: { playing: false, position_sample: 0, musical: { bar: 1, beat: 1, tick: 0 }, loop_enabled: false, loop_start: 0, loop_end: 0, metronome_enabled: false, metronome_volume: 0.7 },
    backend: { state: "ready", detail: "DOM fixture", events: [], sr_mode: { is_resampled: false, device_sr: 48000, project_sr: 48000 } }, media_issues: [],
    recording: { recording: false, armed_track: null, input_source: null, input_level: 0, received_note: null, preview_frames: 0, monitor_dropped_events: 0, monitor_forward_failures: 0, dropped_samples: 0, count_in_bars: 0 },
  };
  vi.mocked(invoke).mockReset();
  vi.mocked(invoke).mockImplementation(async (command, args = {}) => {
    if (command === "query_state") return structuredClone(project);
    if (command === "get_plugin_catalog") return { plugins: [], status: { phase: "ready", worker_running: false, scan_id: 1, discovered: 0, stage: null, error: null, pass_index: 1, remaining_bundles: 0, stop_reason: null, catalog_revision: 1 } };
    if (command === "get_app_settings") return { general: { language: "en", terminology_mode: "friendly" }, audio: { output_device: null, sample_rate: null, buffer_size: null, default_input_device: null, metronome_volume: 0.7 }, library: { loop_folders: [] } };
    if (command === "get_loop_library_index_status") return { indexing: false, total: 0, embedded: 0, last_error: null, retry_pending: false };
    if (command === "recording_inputs") return [{ id: "mic", name: "Studio microphone", is_default: false }, { id: "midir:0", name: "Keys", is_default: true }];
    if (command === "list_drafts" || command === "get_parameter_metadata" || command === "get_plugin_bus_layouts" || command === "list_loop_library" || command === "output_devices") return [];
    if (command === "start_recording" || command === "stop_recording") {
      const recording = command === "start_recording";
      project.recording.recording = recording;
      project.transport.playing = recording;
      return structuredClone(project.recording);
    }
    if (command === "arm_recording") {
      if (typeof args !== "object" || args === null || Array.isArray(args) || args instanceof ArrayBuffer || ArrayBuffer.isView(args)) throw new Error("Expected IPC object");
      edits.push({ command, args });
      project = { ...project, recording: { ...project.recording, armed_track: args.track as string | null,
        input_source: typeof args.inputSource === "string" ? args.inputSource : null,
        ...(typeof args.captureChannels === "number" ? { capture_channels: args.captureChannels } : {}) } };
      return structuredClone(project.recording);
    }
    return null;
  });
  host = document.createElement("div"); document.body.append(host); root = createRoot(host);
  await act(async () => root.render(<I18nProvider initialLanguage="en"><App skipProjectStart /></I18nProvider>));
});
afterEach(async () => { await act(async () => root.unmount()); host.remove(); vi.restoreAllMocks(); vi.unstubAllGlobals(); });
const header = (name: string) => Array.from(host.querySelectorAll<HTMLElement>(".track-header")).find(el => el.getAttribute("aria-label")?.startsWith(`${name}, `))!;
const click = async (element: Element, modifiers = {}) => { expect(element).toBeTruthy(); await act(async () => element.dispatchEvent(new MouseEvent("click", { bubbles: true, ...modifiers }))); };
const armButton = (name: string) => header(name).querySelector<HTMLButtonElement>(".record-arm")!;
const expectArm = (name: string, armed: boolean) => {
  expect(armButton(name).getAttribute("aria-label")).toBe(`${armed ? "Disarm" : "Arm"} ${name}`);
  expect(armButton(name).getAttribute("aria-pressed")).toBe(String(armed));
};

it("shares the capture format and audio device between the inspector and mixer", async () => {
  await click(header("Audio").querySelector("strong")!);
  await click(Array.from(host.querySelectorAll('.bottom-dock [role="tab"]')).find(tab => tab.textContent === "Mixer")!);
  const mixer = host.querySelector(".mixer-strips .strip-input")!;
  const inspector = host.querySelector(".inspector-strips .strip-input")!;
  expect(mixer.querySelectorAll("circle")).toHaveLength(1);
  await click(inspector.querySelector(".input-format")!);
  expect(edits[0].args).toEqual({ track: "Audio", inputSource: null, countInBars: 0, captureChannels: 2 });
  expect(mixer.querySelectorAll("circle")).toHaveLength(2);
  const select = mixer.querySelector("select")!;
  expect([...select.options].map(option => option.value)).toEqual(["", "mic"]);
  await act(async () => { select.value = "mic"; select.dispatchEvent(new Event("change", { bubbles: true })); });
  expect(inspector.querySelector("select")!.value).toBe("mic");
  await click(mixer.querySelector(".input-format")!);
  expect(edits[2].args).toEqual({ track: "Audio", inputSource: "mic", countInBars: 0, captureChannels: 1 });
  expect(inspector.querySelectorAll("circle")).toHaveLength(1);
  await click(armButton("MIDI"));
  expect(edits[3].args).toMatchObject({ track: "MIDI", inputSource: null });
});

it.each(["stop", "space"])("finalizes the live audio take with %s instead of stopping only playback", async action => {
  await click(armButton("Audio"));
  await click(host.querySelector(".transport-record")!);
  expect(project.recording.recording).toBe(true);
  vi.mocked(invoke).mockClear();
  if (action === "stop") await click(host.querySelector(".transport-stop")!);
  else await act(async () => {
    document.body.dispatchEvent(new KeyboardEvent("keydown", { key: " ", code: "Space", bubbles: true, cancelable: true }));
    document.body.dispatchEvent(new KeyboardEvent("keyup", { key: " ", code: "Space", bubbles: true }));
  });
  const calls = vi.mocked(invoke).mock.calls.map(([name]) => name);
  expect(calls.filter(name => name === "stop_recording")).toHaveLength(1);
  expect(calls).not.toContain("transport_toggle");
  expect(calls).not.toContain("transport_control");
  expect(project.recording.recording).toBe(false);
});

it("refreshes same-revision arm/disarm labels and emits null on the next UI click", async () => {
  const documentState = structuredClone(project);
  expectArm("Audio", false);
  await click(armButton("Audio"));
  expect(edits[0]).toEqual({ command: "arm_recording", args: { track: "Audio", inputSource: null, countInBars: 0 } });
  expect(project.revision).toBe(3);
  expectArm("Audio", true);
  await click(armButton("Audio"));
  expect(edits[1]).toEqual({ command: "arm_recording", args: { track: null, inputSource: null, countInBars: 0 } });
  expectArm("Audio", false);
  expect(project).toEqual(documentState);
});

it("builds the next disarm command from the authoritative same-revision refresh", async () => {
  await click(armButton("Audio"));
  await click(armButton("Audio"));
  expect(edits.map(edit => edit.args.track)).toEqual(["Audio", null]);
  expect(project.recording.armed_track).toBeNull();
  expect(project.revision).toBe(3);
});

it("moves the controlled armed state from Audio to MIDI without a document edit", async () => {
  await click(armButton("Audio"));
  await click(armButton("MIDI"));
  expect(edits.map(edit => edit.args.track)).toEqual(["Audio", "MIDI"]);
  expect(project.revision).toBe(3);
  expectArm("Audio", false);
  expectArm("MIDI", true);
  await click(armButton("MIDI"));
  expect(edits[2].args.track).toBeNull();
  expectArm("MIDI", false);
});

it("displays the input stream error when stop_recording fails and reconciles recording state", async () => {
  await click(armButton("Audio"));
  await click(host.querySelector(".transport-record")!);
  expect(project.recording.recording).toBe(true);

  const streamError = "recording stopped due to audio input error (Xrun: audio input buffer overrun (xrun)); partial WAV at /test/partial.wav";
  const baseImpl = vi.mocked(invoke).getMockImplementation()!;
  vi.mocked(invoke).mockImplementation(async (command, args = {}) => {
    if (command === "stop_recording") {
      project.recording.recording = false;
      project.recording.recording_error = streamError;
      project.recording.partial_file = "/test/partial.wav";
      project.transport.playing = false;
      throw streamError;
    }
    return baseImpl(command, args);
  });

  await click(host.querySelector(".transport-stop")!);
  const alert = host.querySelector<HTMLElement>('.error[role="alert"]');
  expect(alert?.textContent).toContain("audio input buffer overrun (xrun)");
  expect(alert?.textContent?.toLowerCase()).not.toContain("metadata fault");
  expect(host.querySelector(".transport-record")?.getAttribute("aria-pressed")).toBe("false");
});
