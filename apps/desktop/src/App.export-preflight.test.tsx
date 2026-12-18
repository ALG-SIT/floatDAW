// @vitest-environment jsdom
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
const calls: Array<{ command: string; args: unknown }> = [];
const listeners = new Map<string, Array<(event: { payload: unknown }) => void>>();
const track = (name: string, kind: TrackDetail["kind"] = "midi"): TrackDetail => ({ track_id: name, name, kind, mute: false, solo: false, gain_db: 0, pan: 0, effects: [], plugin_health: [], automation: [], clips: [] });
beforeEach(async () => {
  calls.length = 0; listeners.clear();
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  localStorage.clear();
  vi.stubGlobal("ResizeObserver", class { observe() {} disconnect() {} unobserve() {} });
  vi.stubGlobal("IntersectionObserver", class { observe() {} disconnect() {} unobserve() {} });
  vi.stubGlobal("matchMedia", () => ({ matches: false, addEventListener() {}, removeEventListener() {} }));
  HTMLElement.prototype.scrollIntoView = vi.fn();
  project = {
    project_id: "first", project_path: "/test/usability.floatproj", revision: 0, load_notice: null, has_unsaved_changes: false,
    sample_rate: 48000, tempo_bpm: 120, tempo_changes: [], meter_segments: [], tracks: [track("A"), track("B")],
    sends: [], markers: [], history: [], prior_history: [], prior_history_truncated: false, can_undo: false, can_redo: false,
    transport: { playing: false, position_sample: 0, musical: { bar: 1, beat: 1, tick: 0 }, loop_enabled: false, loop_start: 0, loop_end: 0, metronome_enabled: false, metronome_volume: 0.7 },
    backend: { state: "ready", detail: "DOM fixture", events: [], sr_mode: { is_resampled: false, device_sr: 48000, project_sr: 48000 } }, media_issues: [],
    recording: { recording: false, armed_track: null, input_source: null, input_level: 0, received_note: null, preview_frames: 0, monitor_dropped_events: 0, monitor_forward_failures: 0, dropped_samples: 0, count_in_bars: 0 },
  };
  vi.mocked(listen).mockImplementation((async (name: string, handler: (event: { payload: unknown }) => void) => {
    listeners.set(name, [...(listeners.get(name) ?? []), handler]);
    return () => listeners.set(name, (listeners.get(name) ?? []).filter(h => h !== handler));
  }) as never);
  vi.mocked(invoke).mockReset();
  vi.mocked(invoke).mockImplementation(async (command, args = {}) => {
    calls.push({ command, args });
    if (command === "query_state") return structuredClone(project);
    if (command === "get_plugin_catalog") return { plugins: [], status: { phase: "ready", worker_running: false, scan_id: 1, discovered: 0, stage: null, error: null, pass_index: 1, remaining_bundles: 0, stop_reason: null, catalog_revision: 1 } };
    if (command === "get_app_settings") return { general: { language: "en", terminology_mode: "friendly" }, audio: { output_device: null, sample_rate: null, buffer_size: null, default_input_device: null, metronome_volume: 0.7 }, library: { loop_folders: [] } };
    if (command === "get_loop_library_index_status") return { indexing: false, total: 0, embedded: 0, last_error: null, retry_pending: false };
    if (command === "list_drafts" || command === "get_parameter_metadata" || command === "recording_inputs" || command === "get_plugin_bus_layouts" || command === "list_loop_library" || command === "output_devices") return [];

    return null;
  });
  host = document.createElement("div"); document.body.append(host); root = createRoot(host);
  await act(async () => root.render(<I18nProvider initialLanguage="en"><App skipProjectStart /></I18nProvider>));
});
afterEach(async () => { await act(async () => root.unmount()); host.remove(); vi.restoreAllMocks(); vi.unstubAllGlobals(); });

const nativeMenu = (payload: string) => act(async () => {
  const handlers = listeners.get("float://native-menu-action");
  expect(handlers?.length).toBeGreaterThan(0);
  handlers?.forEach(handler => handler({ payload }));
});
const midiDialog = () => host.querySelector(".midi-export-dialog");
const trackCheckbox = (name: string) => midiDialog()?.querySelector<HTMLInputElement>(`[aria-label="${name}"]`);

it("does not queue the native MIDI export command while waiting for a project", async () => {
  const invokeProject = vi.mocked(invoke).getMockImplementation()!;
  let receiveProject: (value: DesktopState) => void = () => { throw new Error("No state request"); };
  vi.mocked(invoke).mockImplementation((command, args) => command === "query_state"
    ? new Promise(resolve => { receiveProject = resolve; }) : invokeProject(command, args));
  await act(async () => root.unmount());
  root = createRoot(host);
  await act(async () => root.render(<I18nProvider initialLanguage="en"><App skipProjectStart /></I18nProvider>));
  expect(host.querySelector("main.loading")).not.toBeNull();
  await nativeMenu("project.export_midi");
  await act(async () => receiveProject(project));
  expect(host.querySelector("main.loading")).toBeNull();
  expect(midiDialog()).toBeNull();
  await nativeMenu("project.export_midi");
  expect(midiDialog()).not.toBeNull();
});

async function makeAppBusy() {
  const baseline = vi.mocked(invoke).getMockImplementation()!;
  let resolveOperation: (value: null) => void = () => { throw new Error("No operation pending"); };
  vi.mocked(invoke).mockImplementation((command, args) => command === "return_to_startup_hub"
    ? new Promise(resolve => { resolveOperation = resolve; }) : baseline(command, args));
  await nativeMenu("project.return_to_hub");
  return () => act(async () => resolveOperation(null));
}

it("ignores native MIDI export during a pending project operation", async () => {
  const finish = await makeAppBusy();
  try {
    await nativeMenu("project.export_midi");
    expect(midiDialog()).toBeNull();
  } finally { await finish(); }
  await nativeMenu("project.export_midi");
  expect(midiDialog()).not.toBeNull();
});

it("disables MIDI export in the palette during a pending project operation", async () => {
  const finish = await makeAppBusy();
  try {
    await act(async () => Array.from(host.querySelectorAll("button")).find(b => b.textContent === "Commands")!.click());
    const option = Array.from(document.querySelectorAll<HTMLElement>('[role="option"]')).find(b => b.textContent?.includes("Export MIDI"))!;
    expect(option.getAttribute("aria-disabled")).toBe("true");
    await act(async () => option.click());
    expect(midiDialog()).toBeNull();
  } finally { await finish(); }
});

it("resets MIDI export selection when a different project ID replaces the same path", async () => {
  await nativeMenu("project.export_midi");
  await act(async () => trackCheckbox("A")!.click());
  expect(trackCheckbox("A")?.checked).toBe(false);
  project = { ...project, project_id: "second", revision: 1 };
  // State refresh occurs through the real App query_state path.
  const handlers = listeners.get("float://event")!;
  await act(async () => handlers.forEach(handler => handler({ payload: { type: "revision", revision: 1 } })));
  expect(calls.filter(call => call.command === "query_state")).toHaveLength(2);
  expect(trackCheckbox("A")?.checked).toBe(true);
});

const change = async (selector: string, value: string) => {
  const input = host.querySelector<HTMLInputElement | HTMLSelectElement>(selector)!;
  const prototype = input instanceof HTMLSelectElement ? HTMLSelectElement.prototype : HTMLInputElement.prototype;
  await act(async () => {
    Object.getOwnPropertyDescriptor(prototype, "value")!.set!.call(input, value);
    input.dispatchEvent(new Event(input instanceof HTMLSelectElement ? "change" : "input", { bubbles: true }));
  });
};
/** 書き出し先はOSの保存ダイアログでだけ選ぶ（入力欄は読み取り専用）。 */
const pick = async (path: string) => {
  const base = vi.mocked(invoke).getMockImplementation()!;
  vi.mocked(invoke).mockImplementation(async (command, args) => command === "plugin:dialog|save" ? path : base(command, args));
  await act(async () => host.querySelector<HTMLButtonElement>(".export-field .path-row button")!.click());
};
const start = () => host.querySelector<HTMLButtonElement>(".export-actions .btn-confirm")!;
const exportsSent = () => calls.filter(c => c.command === "export_audio");
const openExport = async () => {
  await act(async () => Array.from(host.querySelectorAll("button")).find(b => b.textContent === "Commands")!.click());
  await act(async () => Array.from(document.querySelectorAll<HTMLElement>('[role="option"], button')).find(b => b.textContent?.includes("Export audio"))!.click());
};

// Exercise the public DOM control; disabled clicks do not invoke the handler.
const clickStart = async () => {
  await act(async () => start().click());
};
it("keeps the output path read-only, blocks export until a file is chosen, then exports", async () => {
  await openExport();
  const input = host.querySelector<HTMLInputElement>("#export-output-path")!;
  expect(input.readOnly).toBe(true);
  expect(start().disabled).toBe(true);
  const count = vi.mocked(listen).mock.calls.length;
  await clickStart();
  expect(exportsSent()).toHaveLength(0);
  expect(vi.mocked(listen).mock.calls.length).toBe(count);
  await pick("mix.wav");
  expect(input.value).toBe("mix.wav");
  expect(start().disabled).toBe(false);
  await clickStart();
  expect(exportsSent()).toHaveLength(1);
  expect(exportsSent()[0].args).toMatchObject({ config: { output_path: "mix.wav" } });
});
it.each(["", "-1", "121"])("disables export for tail %j without sending IPC, then exports after correction", async value => {
  await openExport(); await pick("mix.wav");
  await change("#export-tail-seconds", value);
  expect(start().disabled).toBe(true);
  expect(host.querySelector("#export-preflight")?.textContent).toContain("0 to 120");
  expect((host.querySelector("#export-tail-seconds") as HTMLInputElement).value).toBe(value);
  await clickStart(); expect(exportsSent()).toHaveLength(0);
  await change("#export-tail-seconds", "0"); expect(start().disabled).toBe(false);
  await clickStart(); expect(exportsSent()).toHaveLength(1);
  expect(exportsSent()[0].args).toMatchObject({ config: { output_path: "mix.wav", tail_seconds: 0 } });
});
it.each([{ start: 0, end: 0 }, { start: 20, end: 10 }])("disables export for empty/reversed loop %j without sending IPC, then exports the whole project", async range => {
  project.transport.loop_start = range.start; project.transport.loop_end = range.end;
  await act(async () => { root.unmount(); }); root = createRoot(host);
  await act(async () => root.render(<I18nProvider initialLanguage="en"><App skipProjectStart /></I18nProvider>));
  await openExport(); await pick("mix.wav"); await change("#export-range", "loop");
  expect(start().disabled).toBe(true);
  expect(host.querySelector("#export-preflight")?.textContent).toContain("non-empty loop range");
  await clickStart(); expect(exportsSent()).toHaveLength(0);
  await change("#export-range", "all"); expect(start().disabled).toBe(false);
  await clickStart(); expect(exportsSent()).toHaveLength(1);
  expect(exportsSent()[0].args).toMatchObject({ config: { output_path: "mix.wav", range_kind: "all" } });
});
it("exports a valid loop even when loop playback is disabled", async () => {
  project.transport.loop_start = 10; project.transport.loop_end = 20;
  await act(async () => { root.unmount(); }); root = createRoot(host);
  await act(async () => root.render(<I18nProvider initialLanguage="en"><App skipProjectStart /></I18nProvider>));
  await openExport(); await change("#export-format", "mp3"); await pick("mix.mp3"); await change("#export-range", "loop");
  expect(start().disabled).toBe(false);
  await clickStart(); expect(exportsSent()).toHaveLength(1);
  expect(exportsSent()[0].args).toMatchObject({ config: { output_path: "mix.mp3", range_kind: "loop" } });
});

it("blocks an empty path inline and re-enables after choosing a file in the real App", async () => {
  await openExport();
  expect(start()).not.toBeNull();
  expect(start().disabled).toBe(true);
  expect(host.querySelector("#export-preflight")?.textContent).toContain("Choose an output file path");
  await act(async () => start().click());
  expect(exportsSent()).toHaveLength(0);
  await pick("mix");
  expect(start().disabled).toBe(false);
  await act(async () => start().click());
  expect(exportsSent()).toHaveLength(1);
  expect(exportsSent()[0].args).toMatchObject({ config: { output_path: "mix.wav" } });
});
