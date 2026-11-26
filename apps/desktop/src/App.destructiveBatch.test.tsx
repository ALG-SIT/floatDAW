// @vitest-environment jsdom
import React, { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { invoke } from "@tauri-apps/api/core";
import App, { destructiveBatchRevision } from "./App";
import { installRemoteBackend } from "./remoteBackend";
import type { ComponentProps } from "react";
import type Timeline from "./Timeline";
import { I18nProvider } from "./i18n";
import type { Batch, DesktopState, TrackDetail } from "./types";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));
vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn(async () => () => {}) }));
// Drawing is outside this DOM/IPC integration test; the actual Timeline gesture
// suite and Chromium regression cover their respective rendering surfaces.
vi.mock("./Timeline", () => ({ default: (props: ComponentProps<typeof Timeline>) => <>
  <button data-testid="view-edit" onClick={() => props.onApplyBatch({ label: "Expand group", commands: [{ kind: "set_track_group_collapsed", payload: { bus: "Return", collapsed: false } }] })}>Expand group</button>
  <button data-testid="clip-delete" onClick={() => props.onApplyBatch({ label: "Delete selected clips", commands: [{ kind: "delete_clip", payload: { clip: "clip-a" } }] })}>Delete clip</button>
  <button data-testid="tempo-toggle" onClick={props.onToggleTempoLane}>Tempo</button>
  {props.renderTempoLane?.({ currentBpm: props.tempoBpm, startTick: 0, endTick: 4_000_000, width: 620, tickToX: tick => tick / 10000, xToTick: x => x * 10000 })}
</> }));
vi.mock("./components/SpectrumAnalyzer", () => ({ default: () => null }));
vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
let root: Root;
let host: HTMLDivElement;
let project: DesktopState;
let rejectNext: boolean;
let nativeCancel = false;
let nativeVoid: unknown = undefined;
let useRemote = true;
const requests: Array<{ command: string; args: Record<string, unknown> }> = [];
const history: DesktopState[] = [];
const responses: string[] = [];
const edits: Array<{ command: string; args: Record<string, unknown> }> = [];
const track = (name: string, kind: TrackDetail["kind"] = "midi"): TrackDetail => ({ track_id: name, name, kind, mute: name === "B", solo: false, gain_db: 0, pan: 0, effects: [], plugin_health: [], automation: [], clips: [] });

beforeEach(async () => {
  edits.length = 0; requests.length = 0; history.length = 0; responses.length = 0;
  rejectNext = false; nativeCancel = false; nativeVoid = undefined; useRemote = true;
  vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(null);
  vi.spyOn(window, "confirm").mockReturnValue(true);
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  localStorage.clear();
  vi.stubGlobal("ResizeObserver", class { observe() {} disconnect() {} unobserve() {} });
  vi.stubGlobal("IntersectionObserver", class { observe() {} disconnect() {} unobserve() {} });
  vi.stubGlobal("matchMedia", () => ({ matches: false, addEventListener() {}, removeEventListener() {} }));
  HTMLElement.prototype.scrollIntoView = vi.fn();
  project = {
    project_path: "/test/tracks.floatproj", revision: 0, load_notice: null, has_unsaved_changes: false,
    sample_rate: 48000, tempo_bpm: 120, tempo_changes: [
      { id: "origin", start_beat: 0, start_sample: 0, bpm: 120, curve: "constant" },
      { id: "tempo", start_beat: 960_000, start_sample: 24000, bpm: 90, curve: "constant" },
    ], meter_segments: [], tracks: [track("Return", "bus"), track("A"), track("Master", "master"), track("B"), track("C")],
    sends: [{ source: "A", destination: "Return", gain: 0, enabled: true, pre_fader: false, source_output: null, destination_input: null }], markers: [], history: [], prior_history: [], prior_history_truncated: false, can_undo: false, can_redo: false,
    transport: { playing: false, position_sample: 0, musical: { bar: 1, beat: 1, tick: 0 }, loop_enabled: false, loop_start: 0, loop_end: 0, metronome_enabled: false, metronome_volume: 0.7 },
    backend: { state: "ready", detail: "DOM fixture", events: [], sr_mode: { is_resampled: false, device_sr: 48000, project_sr: 48000 } }, media_issues: [],
    recording: { recording: false, armed_track: null, input_source: null, input_level: 0, received_note: null, preview_frames: 0, monitor_dropped_events: 0, monitor_forward_failures: 0, dropped_samples: 0, count_in_bars: 0 },
  };
  project.revision = 42;
  project.tracks.find(t => t.track_id === "A")!.automation = [{ id: "lane", target: { kind: "track_fader", track: "A" }, timebase: "musical", state: { state: "active" }, points: [{ at: { type: "musical", start: 0 }, value: -3, curve: { curve: "linear" } }] }];
  const backend = async (command: string, args: Record<string, unknown> = {}): Promise<unknown> => {
    if (command === "transport_register") return "test-transport-ticket";
    if (command === "transport_toggle") {
      project.transport.playing = !project.transport.playing;
      return { ...project.transport };
    }
    if (command === "save_project") {
      if (rejectNext) throw new Error("Save refused");
      return null;
    }
    if (command === "query_state") return structuredClone(project);
    if (command === "get_plugin_catalog") return { plugins: [], status: { phase: "ready", worker_running: false, scan_id: 1, discovered: 0, stage: null, error: null, pass_index: 1, remaining_bundles: 0, stop_reason: null, catalog_revision: 1 } };
    if (command === "get_app_settings") return { general: { language: "en", terminology_mode: "friendly" }, audio: { output_device: null, sample_rate: null, buffer_size: null, default_input_device: null, metronome_volume: 0.7 }, library: { loop_folders: [] } };
    if (command === "get_loop_library_index_status") return { indexing: false, total: 0, embedded: 0, last_error: null, retry_pending: false };
    if (["list_drafts", "get_parameter_metadata", "recording_inputs", "get_plugin_bus_layouts", "list_loop_library", "output_devices"].includes(command)) return [];
    if (command === "undo") {
      const previous = history.pop();
      if (!previous) throw new Error("Nothing to undo");
      project = { ...previous, revision: project.revision + 1, can_undo: history.length > 0 };
      return {};
    }
    if (command === "create_midi_clip") {
      history.push(structuredClone(project));
      project.revision++; project.can_undo = true;
      return null;
    }
    if (command === "apply_batch" || command === "confirm_destructive") {
      edits.push({ command, args: structuredClone(args) });
      if (!useRemote && command === "confirm_destructive" && nativeCancel) return null;
      if (args.base_revision !== undefined && args.base_revision !== project.revision) throw new Error("Stale revision");
      if (rejectNext) throw new Error("Atomic edit refused");
      history.push(structuredClone(project));
      const batch = args.batch as Batch;
      for (const entry of batch.commands) {
        if (entry.kind === "add_track") project.tracks.push({ ...track(entry.payload.id, entry.payload.kind), name: entry.payload.name });
        if (entry.kind === "delete_tempo_change") project.tempo_changes = project.tempo_changes.filter(t => t.id !== entry.payload.id);
        if (entry.kind === "clear_automation") project.tracks.find(t => t.track_id === "A")!.automation[0].points = [];
        if (entry.kind === "delete_track") project.tracks = project.tracks.filter(t => t.track_id !== entry.payload.track);
        if (entry.kind === "remove_send") project.sends = project.sends.filter(s => s.source !== entry.payload.source || s.destination !== entry.payload.destination);
        if (entry.kind === "set_track_param" && entry.payload.value.type === "volume") project.tracks.find(t => t.track_id === entry.payload.track)!.gain_db = entry.payload.value.value;
      }
      project.revision++; project.can_undo = true;
      responses.push(batch.label);
      return useRemote ? { revision: project.revision } : nativeVoid;
    }
    return null;
  };
  installRemoteBackend("http://127.0.0.1:43123", "test-token");
  vi.stubGlobal("fetch", vi.fn(async (url: string, options?: RequestInit) => {
    const command = url.split("/invoke/")[1];
    if (!command) return { ok: true, body: null };
    const args = JSON.parse(String(options?.body ?? "{}"));
    requests.push({ command, args });
    try { const result = await backend(command, args); return { ok: true, json: async () => ({ result }) }; }
    catch (error) { return { ok: true, json: async () => ({ error: String(error) }) }; }
  }));
  vi.mocked(invoke).mockReset();
  vi.mocked(invoke).mockImplementation(async (command, args = {}) => {
    if (typeof args !== "object" || args === null || Array.isArray(args) || args instanceof ArrayBuffer || ArrayBuffer.isView(args)) throw new Error("Expected IPC object");
    if (useRemote) return window.__TAURI_INTERNALS__!.invoke(command, args);
    // Native IPC contract: Option<Applied> is null on cancellation; ordinary void is undefined.
    const { convertTopLevelArgs } = await import("./remoteBackend");
    return backend(command, convertTopLevelArgs(args));
  });
  host = document.createElement("div"); document.body.append(host); root = createRoot(host);
  await act(async () => root.render(<I18nProvider initialLanguage="en"><App skipProjectStart /></I18nProvider>));
});
afterEach(async () => { await act(async () => root.unmount()); host.remove(); vi.restoreAllMocks(); vi.unstubAllGlobals(); delete window.__TAURI_INTERNALS__; });
const header = (name: string) => Array.from(host.querySelectorAll<HTMLElement>(".track-header")).find(el => el.getAttribute("aria-label")?.startsWith(`${name}, `))!;
const button = (parent: Element, label: string) => Array.from(parent.querySelectorAll<HTMLButtonElement>("button")).find(el => el.getAttribute("aria-label") === label || el.textContent === label)!;
const click = async (element: Element, modifiers = {}) => { expect(element).toBeTruthy(); await act(async () => element.dispatchEvent(new MouseEvent("click", { bubbles: true, ...modifiers }))); };
const select = (name: string, modifiers = {}) => click(header(name).querySelector("strong")!, modifiers);


// Meter polling is independent of a user mutation and carries no revision.
const operationRequests = () => requests.filter(r => !["query_track_meters", "query_master_meter", "query_gain_reduction_meters", "query_master_spectrum"].includes(r.command));
const noErrors = () => expect(document.querySelector('[role="alert"]')).toBeNull();
const clearAutomation = async () => {
  if (!header("A").querySelector(".automation-lane-header")) await click(button(header("A"), "A, Toggle Automation Lane"));
  await click(button(header("A"), "Clear Automation"));
  await click(header("A").querySelector(".automation-clear-confirm")!);
};

it("a rejected group edit releases busy and Save gates; stale play projection cannot suppress the next toggle", async () => {
  rejectNext = true;
  await click(host.querySelector('[data-testid="view-edit"]')!);
  expect(edits.at(-1)?.args.batch).toEqual({ label: "Expand group", commands: [{ kind: "set_track_group_collapsed", payload: { bus: "Return", collapsed: false } }] });
  expect(host.textContent).toContain("Atomic edit refused");
  const press = async (key: string, extra = {}) => {
    await act(async () => {
      host.dispatchEvent(new KeyboardEvent("keydown", { key, code: key === " " ? "Space" : "KeyS", bubbles: true, ...extra }));
      host.dispatchEvent(new KeyboardEvent("keyup", { key, code: key === " " ? "Space" : "KeyS", bubbles: true, ...extra }));
    });
  };
  // The UI initially projects stopped; the backend, not that projection, toggles.
  project.transport.playing = true;
  await press(" ");
  expect(project.transport.playing).toBe(false);
  await press(" ");
  expect(project.transport.playing).toBe(true);
  expect(requests.filter(r => r.command === "transport_toggle")).toHaveLength(2);
  await press("s", { metaKey: true });
  expect(host.textContent).toContain("Save refused");
  rejectNext = false;
  await press("s", { metaKey: true });
  expect(requests.filter(r => r.command === "save_project")).toHaveLength(2);
  noErrors();
});

it("TempoLane deletion sends the displayed revision through the actual App batch wrapper", async () => {
  await click(host.querySelector('[data-testid="tempo-toggle"]')!);
  const node = host.querySelectorAll(".tempo-lane-node")[1];
  await act(async () => node.dispatchEvent(new KeyboardEvent("keydown", { bubbles: true, key: "Delete" })));
  expect(edits).toHaveLength(1);
  expect(edits[0].args.base_revision).toBe(42);
  expect(edits[0].args.approve).toBe(true);
  expect(project.tempo_changes.map(t => t.id)).toEqual(["origin"]);
  noErrors();
});

it("TrackHeader automation clear sends the displayed revision through the actual App batch wrapper", async () => {
  await clearAutomation();
  expect(edits).toHaveLength(1);
  expect(edits[0].args.base_revision).toBe(42);
  expect(edits[0].args.approve).toBe(true);
  expect(project.tracks.find(t => t.track_id === "A")!.automation[0].points).toEqual([]);
  noErrors();
});

const deleteTrack = async () => {
  await act(async () => header("A").dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true })));
  await click(document.body.querySelector('[role="menu"][aria-label="A, more actions"] .track-delete-item')!);
};
const editGain = async () => {
  const gain = header("A").querySelector('[aria-label="A, Gain"]')!;
  await act(async () => gain.dispatchEvent(new KeyboardEvent("keydown", { bubbles: true, key: "ArrowDown" })));
  await act(async () => gain.dispatchEvent(new KeyboardEvent("keyup", { bubbles: true, key: "ArrowDown" })));
  expect(project.tracks.find(t => t.track_id === "A")!.gain_db).toBe(-0.5);
};

it.each(["remote", "native"])("%s track delete cancellation has no Undo or success and accepted Undo restores only deletion after a prior gain edit", async mode => {
  useRemote = mode === "remote";
  await editGain();
  const before = structuredClone(project);
  const historyBefore = structuredClone(history);
  const requestsBefore = operationRequests().length;
  vi.mocked(window.confirm).mockReturnValue(false); nativeCancel = true;
  await deleteTrack();
  expect(host.querySelector(".undo-notice")).toBeNull();
  expect(host.querySelector(".undo-notice-action")).toBeNull();
  noErrors();
  expect(project).toEqual(before);
  expect(history).toEqual(historyBefore);
  if (useRemote) expect(operationRequests().slice(requestsBefore)).toEqual([]);

  vi.mocked(window.confirm).mockReturnValue(true); nativeCancel = false;
  // Native successful destructive operations return an Applied object, not void.
  nativeVoid = { revision: before.revision + 1 };
  await deleteTrack();
  expect(host.querySelector(".undo-notice")?.textContent).toContain("A");
  expect(project.tracks.some(t => t.track_id === "A")).toBe(false);
  expect(history).toHaveLength(historyBefore.length + 1);
  await click(host.querySelector(".undo-notice-action")!);
  expect(project.tracks.find(t => t.track_id === "A")!.gain_db).toBe(-0.5);
  expect(history).toEqual(historyBefore);
  expect(header("A").querySelector('[aria-label="A, Gain"]')?.getAttribute("aria-valuetext")).toContain("-0.5");
  expect(host.querySelector(".undo-notice")).toBeNull();
  noErrors();
});

it("TempoLane dismiss is quiet and sends no mutation or revision read", async () => {
  await click(host.querySelector('[data-testid="tempo-toggle"]')!);
  const before = structuredClone(project), requestsBefore = operationRequests().length;
  vi.mocked(window.confirm).mockReturnValue(false);
  await act(async () => host.querySelectorAll(".tempo-lane-node")[1].dispatchEvent(new KeyboardEvent("keydown", { bubbles: true, key: "Delete" })));
  expect(window.confirm).toHaveBeenCalledWith(expect.stringContaining("Target revision: 42"));
  expect(operationRequests().slice(requestsBefore)).toEqual([]);
  expect(project).toEqual(before); expect(history).toHaveLength(0);
  expect(host.querySelector(".undo-notice")).toBeNull(); noErrors();
});

it("TrackHeader automation dismiss is quiet and sends no mutation or revision read", async () => {
  const before = structuredClone(project), requestsBefore = operationRequests().length;
  vi.mocked(window.confirm).mockReturnValue(false);
  await clearAutomation();
  expect(window.confirm).toHaveBeenCalledWith(expect.stringContaining("Target revision: 42"));
  expect(operationRequests().slice(requestsBefore)).toEqual([]);
  expect(project).toEqual(before); expect(history).toHaveLength(0);
  expect(host.querySelector(".undo-notice")).toBeNull(); noErrors();
});

it.each([null, undefined])("non-destructive native IPC resolving %s still commits, refreshes and succeeds", async result => {
  useRemote = false; nativeVoid = result;
  await editGain();
  expect(history).toHaveLength(1);
  expect(header("A").querySelector('[aria-label="A, Gain"]')?.getAttribute("aria-valuetext")).toContain("-0.5");
  expect(host.querySelector(".undo-notice")).toBeNull(); noErrors();
});


it("SEND removal dismiss remains quiet through the actual TrackSends action handler", async () => {
  await select("A");
  await click(Array.from(host.querySelectorAll<HTMLElement>('.bottom-dock [role="tab"]')).find(el => el.textContent === "Mixer")!);
  const strip = Array.from(host.querySelectorAll(".channel-strip")).find(el => el.querySelector(".strip-name")?.textContent === "A")!;
  const before = structuredClone(project), requestsBefore = operationRequests().length;
  vi.mocked(window.confirm).mockReturnValue(false);
  const row = strip.querySelector(".mixer-send-row")!;
  await act(async () => row.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true })));
  await click(document.body.querySelector(".send-dialog .send-remove-btn")!);
  expect(window.confirm).toHaveBeenCalledWith(expect.stringContaining("Target revision: 42"));
  expect(operationRequests().slice(requestsBefore)).toEqual([]);
  expect(project).toEqual(before); expect(history).toHaveLength(0); noErrors();
  expect(document.body.textContent).not.toContain("Could not update send");
});

it("fails closed before native IPC when the displayed snapshot has no revision", async () => {
  await act(async () => root.unmount());
  Reflect.deleteProperty(project, "revision");
  useRemote = false;
  root = createRoot(host);
  await act(async () => root.render(<I18nProvider initialLanguage="en"><App skipProjectStart /></I18nProvider>));
  await deleteTrack();
  expect(edits).toHaveLength(0);
  expect(history).toHaveLength(0);
  expect(host.querySelector(".undo-notice")).toBeNull();
  expect(host.querySelector('[role="alert"]')?.textContent).toContain("revision");
});


it.each([[0, 42, 0], [7, 42, 7], [undefined, 42, 42]])("revision policy prefers explicit %s over displayed %s", (explicit, displayed, expected) => {
  expect(destructiveBatchRevision(explicit, displayed)).toBe(expected);
});

it.each([undefined, -1, 1.5, Number.NaN, Number.MAX_SAFE_INTEGER + 1])("revision policy fails closed on %s without substituting a newer target", revision => {
  expect(() => destructiveBatchRevision(revision, revision === undefined ? undefined : 42)).toThrow("revision");
});


it.each(["remote", "native"])("%s Timeline clip delete cancellation cannot show success or Undo", async mode => {
  useRemote = mode === "remote"; nativeCancel = true;
  vi.mocked(window.confirm).mockReturnValue(false);
  const before = structuredClone(project), requestsBefore = operationRequests().length;
  await click(host.querySelector('[data-testid="clip-delete"]')!);
  expect(host.querySelector(".undo-notice")).toBeNull(); noErrors();
  expect(project).toEqual(before); expect(history).toHaveLength(0);
  if (useRemote) expect(operationRequests().slice(requestsBefore)).toEqual([]);
});

it("App rejects stale accepted deletion with the original snapshot revision and no retry or success", async () => {
  const requestsBefore = operationRequests().length;
  vi.mocked(window.confirm).mockImplementation(message => {
    expect(message).toContain("Target revision: 42");
    expect(message).toContain('"track": "A"');
    history.push(structuredClone(project));
    project.revision++; project.tracks.find(t => t.track_id === "A")!.pan = 0.25;
    return true;
  });
  await deleteTrack();
  expect(window.confirm).toHaveBeenCalledOnce();
  expect(operationRequests().slice(requestsBefore)).toEqual([{ command: "confirm_destructive", args: {
    batch: { label: "Delete A", commands: [{ kind: "delete_track", payload: { track: "A" } }] },
    source: "ui", action_id: "command.delete_track", base_revision: 42, approve: true,
  } }]);
  expect(project.revision).toBe(43); expect(history).toHaveLength(1);
  expect(project.tracks.find(t => t.track_id === "A")!.pan).toBe(0.25);
  expect(host.querySelector(".undo-notice")).toBeNull();
  expect(host.querySelector('[role="alert"]')?.textContent).toContain("Stale revision");
});

it("SEND actual mutation failure keeps the App error while cancellation remains quiet", async () => {
  await select("A");
  await click(Array.from(host.querySelectorAll<HTMLElement>('.bottom-dock [role="tab"]')).find(el => el.textContent === "Mixer")!);
  const strip = Array.from(host.querySelectorAll(".channel-strip")).find(el => el.querySelector(".strip-name")?.textContent === "A")!;
  const before = structuredClone(project);
  rejectNext = true;
  const row = strip.querySelector(".mixer-send-row")!;
  await act(async () => row.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true })));
  await click(document.body.querySelector(".send-dialog .send-remove-btn")!);
  expect(project).toEqual(before); expect(history).toHaveLength(0);
  expect(host.querySelector('[role="alert"]')?.textContent).toContain("Atomic edit refused");
});

it("guided template preserves an omitted revision across sequential non-destructive edits", async () => {
  await act(async () => root.unmount());
  project.tracks = []; project.sends = [];
  root = createRoot(host);
  await act(async () => root.render(<I18nProvider initialLanguage="en"><App /></I18nProvider>));
  await click(host.querySelector(".project-start-template")!);
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 0)); });
  const batches = edits.filter(entry => entry.command === "apply_batch");
  expect(batches).toHaveLength(2);
  expect(batches[0].args.base_revision).toBe(42);
  expect(batches[1].args.action_id).toBe("template.guided_sections");
  expect(batches[1].args.base_revision).toBeUndefined();
  expect((batches[1].args.batch as Batch).commands.map(command => command.kind)).toEqual(["add_marker", "add_marker", "add_marker"]);
  expect(responses).toHaveLength(2);
  expect(project.revision).toBe(45);
  noErrors();
});
