// @vitest-environment jsdom
import React, { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { invoke } from "@tauri-apps/api/core";
import App from "./App";
import { I18nProvider } from "./i18n";
import type { Batch, DesktopState, TrackDetail } from "./types";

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
let rejectNext: boolean;
const edits: Array<{ command: string; args: Record<string, unknown> }> = [];
const track = (name: string, kind: TrackDetail["kind"] = "midi"): TrackDetail => ({ track_id: name, name, kind, mute: name === "B", solo: false, gain_db: 0, pan: 0, effects: [], plugin_health: [], automation: [], clips: [] });

beforeEach(async () => {
  edits.length = 0; rejectNext = false;
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  localStorage.clear();
  vi.stubGlobal("ResizeObserver", class { observe() {} disconnect() {} unobserve() {} });
  vi.stubGlobal("IntersectionObserver", class { observe() {} disconnect() {} unobserve() {} });
  vi.stubGlobal("matchMedia", () => ({ matches: false, addEventListener() {}, removeEventListener() {} }));
  HTMLElement.prototype.scrollIntoView = vi.fn();
  project = {
    project_path: "/test/tracks.floatproj", revision: 0, load_notice: null, has_unsaved_changes: false,
    sample_rate: 48000, tempo_bpm: 120, tempo_changes: [], meter_segments: [], tracks: [track("Return", "bus"), track("A"), track("Master", "master"), track("B"), track("C")],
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
    if (command === "list_drafts" || command === "get_parameter_metadata" || command === "recording_inputs" || command === "get_plugin_bus_layouts" || command === "list_loop_library" || command === "output_devices") return [];
    if (command === "apply_batch" || command === "confirm_destructive" || command === "duplicate_tracks") {
      if (typeof args !== "object" || args === null || Array.isArray(args) || args instanceof ArrayBuffer || ArrayBuffer.isView(args)) throw new Error("Expected IPC object");
      edits.push({ command, args });
      if (rejectNext) { rejectNext = false; throw new Error("Atomic edit refused"); }
      if (args.baseRevision !== project.revision) throw new Error("Stale revision");
      const next = structuredClone(project);
      if (command === "duplicate_tracks") {
        for (const id of args.trackIds as string[]) {
          const source = next.tracks.find(t => t.track_id === id)!;
          next.tracks.push({ ...structuredClone(source), track_id: crypto.randomUUID(), name: `${source.name} copy` });
        }
      } else {
        for (const entry of (args.batch as Batch).commands) {
          if (entry.kind === "set_track_param") {
            const target = next.tracks.find(t => t.track_id === entry.payload.track)!;
            if (entry.payload.value.type === "mute") target.mute = entry.payload.value.value;
            if (entry.payload.value.type === "solo") target.solo = entry.payload.value.value;
          }
          if (entry.kind === "insert_effect") next.tracks.find(t => t.track_id === entry.payload.track)!.effects.push({ id: entry.payload.instance, stable_slot_id: entry.payload.instance, plugin_id: { backend: "built_in", id: entry.payload.plugin_id.replace("builtin:", "") }, enabled: true, params: {}, state_ref: null, latency_samples: 0 });
        }
      }
      project = { ...next, revision: next.revision + 1 };
      return { opaque: true };
    }
    return null;
  });
  host = document.createElement("div"); document.body.append(host); root = createRoot(host);
  await act(async () => root.render(<I18nProvider initialLanguage="en"><App skipProjectStart /></I18nProvider>));
});
afterEach(async () => { await act(async () => root.unmount()); host.remove(); vi.restoreAllMocks(); vi.unstubAllGlobals(); });
const header = (name: string) => Array.from(host.querySelectorAll<HTMLElement>(".track-header")).find(el => el.getAttribute("aria-label")?.startsWith(`${name}, `))!;
const button = (parent: Element, label: string) => Array.from(parent.querySelectorAll<HTMLButtonElement>("button")).find(el => el.getAttribute("aria-label") === label || el.textContent === label)!;
const click = async (element: Element, modifiers = {}) => { expect(element).toBeTruthy(); await act(async () => element.dispatchEvent(new MouseEvent("click", { bubbles: true, ...modifiers }))); };
const select = (name: string, modifiers = {}) => click(header(name).querySelector("strong")!, modifiers);

it.each([{ metaKey: true }, { ctrlKey: true }])("selects visible non-master tracks only in the header and duplicates them in one request: %j", async modifier => {
  project.track_groups = [{ bus: "Return", members: ["C"], collapsed: true }];
  await select("C");
  vi.spyOn(Date, "now").mockReturnValue(Date.now() + 1000);
  project.revision++;
  await act(async () => { window.dispatchEvent(new Event("focus")); });
  expect(header("C")).toBeUndefined();
  const key = async (element: Element, options = {}) => {
    const event = new KeyboardEvent("keydown", { bubbles: true, cancelable: true, key: "a", ...modifier, ...options });
    await act(async () => { element.dispatchEvent(event); });
    return event.defaultPrevented;
  };
  expect(await key(host)).toBe(false);
  expect(await key(header("B"), { isComposing: true })).toBe(false);
  expect(await key(header("B"), { shiftKey: true })).toBe(false);
  expect(await key(header("B"))).toBe(true);
  expect(header("B").getAttribute("aria-current")).toBe("true");
  expect(header("Master").classList.contains("selected")).toBe(false);
  await act(async () => header("B").dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true })));
  await click(button(document.body.querySelector('[role="menu"][aria-label="B, more actions"]')!, "Duplicate with clips"));
  expect(edits).toEqual([{ command: "duplicate_tracks", args: { trackIds: ["Return", "A", "B"], baseRevision: 1, includeClips: true } }]);
});

it("leaves unhandled piano roll keys to the editor even with a track selected", async () => {
  await select("B");
  const editor = document.createElement("section");
  editor.className = "piano-roll-container";
  host.append(editor);
  for (const key of ["a", "d"]) {
    const event = new KeyboardEvent("keydown", { key, ctrlKey: true, bubbles: true, cancelable: true });
    await act(async () => { editor.dispatchEvent(event); });
    expect(event.defaultPrevented).toBe(false);
  }
  expect(host.querySelectorAll(".track-header.selected")).toHaveLength(1);
  expect(edits).toEqual([]);
});

it("only mounts the library search on the Loops tab", async () => {
  const browser = host.querySelector(".browser-pane")!;
  const tab = (id: string) => browser.querySelector(`#browser-tab-${id}`)!;
  const search = () => browser.querySelector(".browser-search-row input");
  await click(tab("inspector"));
  expect(search()).toBeNull();
  await click(tab("sections"));
  expect(search()).toBeNull();
  await click(tab("loops"));
  expect(search()).toBeInstanceOf(HTMLInputElement);
});

it("opens the browser on Loops and focuses its search on Command+F", async () => {
  const toggle = host.querySelector(".library-toggle")!;
  await click(toggle);
  expect(toggle.getAttribute("aria-expanded")).toBe("false");
  await act(async () => {
    toggle.dispatchEvent(new KeyboardEvent("keydown", { key: "f", metaKey: true, bubbles: true, cancelable: true }));
  });
  await act(async () => { await new Promise(requestAnimationFrame); });
  const search = host.querySelector(".browser-search-row input");
  expect(search).toBeInstanceOf(HTMLInputElement);
  expect(document.activeElement).toBe(search);
});

it("duplicates selected non-master tracks through the exact IPC, refreshes opaque results, preserves focus, and protects typing", async () => {
  await select("A"); await select("Master", { ctrlKey: true }); await select("B", { metaKey: true });
  await act(async () => header("B").dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true })));
  await click(button(document.body.querySelector('[role="menu"][aria-label="B, more actions"]')!, "Duplicate settings only"));
  expect(edits).toEqual([{ command: "duplicate_tracks", args: { trackIds: ["A", "B"], baseRevision: 0 } }]);
  expect(host.querySelectorAll(".track-header").length).toBe(7);
  expect(host.querySelectorAll(".track-header.selected").length).toBe(3);
  expect(header("B").getAttribute("aria-current")).toBe("true");
  await act(async () => header("B").querySelector("strong")!.dispatchEvent(new MouseEvent("dblclick", { bubbles: true })));
  const input = header("B").querySelector<HTMLInputElement>('input:not([type="range"])')!;
  await act(async () => input.dispatchEvent(new KeyboardEvent("keydown", { bubbles: true, key: "d", ctrlKey: true })));
  expect(edits).toHaveLength(1);
  await act(async () => header("A").dispatchEvent(new KeyboardEvent("keydown", { bubbles: true, key: "d", metaKey: true })));
  expect(edits[1]).toEqual({ command: "duplicate_tracks", args: { trackIds: ["A", "B"], baseRevision: 1 } });
  expect(host.querySelectorAll(".track-header").length).toBe(9);
  expect(new Set(project.tracks.map(track => track.track_id)).size).toBe(9);
});

it("uses surface order and one atomic boolean batch without collapsing selection on controls", async () => {
  await select("Return"); await select("B", { shiftKey: true });
  expect(host.querySelectorAll(".track-header.selected").length).toBe(4);
  await click(Array.from(host.querySelectorAll<HTMLElement>('.bottom-dock [role="tab"]')).find(el => el.textContent === "Mixer")!);
  const strip = (name: string) => Array.from(host.querySelectorAll(".channel-strip")).find(el => el.querySelector(".strip-name")?.textContent === name)!;
  await click(strip("A").querySelector(".strip-name")!);
  await click(strip("C").querySelector(".strip-name")!, { shiftKey: true });
  expect(host.querySelectorAll(".channel-strip.selected").length).toBe(3);
  expect(strip("Return").classList.contains("selected")).toBe(false);
  expect(strip("Master").classList.contains("selected")).toBe(false);
  await select("A"); await select("B", { ctrlKey: true });
  await click(button(header("B"), "B, Mute"));
  expect((edits[0].args.batch as Batch).commands).toEqual(["A", "B"].map(track => ({ kind: "set_track_param", payload: { track, value: { type: "mute", value: false } } })));
  expect(host.querySelectorAll(".track-header.selected").length).toBe(2);
  rejectNext = true;
  await click(button(header("A"), "A, Solo"));
  expect(project.tracks.every(t => !t.solo)).toBe(true);
  expect(host.querySelectorAll(".track-header.selected").length).toBe(2);
});

it("inserts independent effects into selected tracks from the mixer and limits instruments to its focused target", async () => {
  await select("B"); await select("C", { ctrlKey: true });
  const mixerTab = Array.from(host.querySelectorAll<HTMLElement>('.bottom-dock [role="tab"]')).find(el => el.textContent === "Mixer")!;
  await click(mixerTab);
  const strips = host.querySelectorAll(".channel-strip");
  const b = Array.from(strips).find(el => button(el, "B"))!;
  await click(b.querySelector(".inserts-add-btn")!);
  expect(host.querySelectorAll(".channel-strip.selected").length).toBe(2);
  const picker = document.querySelector('[role="dialog"][aria-label="Effect browser"]')!;
  await chooseInsert(picker, "Modulation", "Chorus");
  const inserts = (edits[0].args.batch as Batch).commands.filter(c => c.kind === "insert_effect");
  expect(inserts.map(c => c.payload.track)).toEqual(["B", "C"]);
  expect(new Set(inserts.map(c => c.payload.instance)).size).toBe(2);
  await click(button(b, "Instrument browser"));
  const instruments = document.querySelector('[role="dialog"][aria-label="Instrument browser"]')!;
  expect(instruments.querySelector("input")?.title).toContain("Instruments apply only to the focused track");
  await chooseInsert(instruments, "Synthesizer", "Float Synth");
  const instrument = (edits[1].args.batch as Batch).commands.filter(c => c.kind === "insert_effect");
  expect(instrument).toHaveLength(1);
  expect(instrument[0].payload.track).toBe("B");
});

async function chooseInsert(picker: Element, category: string, name: string) {
  for (const label of [category, name, "Stereo"]) {
    await click(Array.from(picker.querySelectorAll(".catalog-pane:last-child button"))
      .find(el => el.querySelector("span")?.textContent === label)!);
  }
}

it.each(["Channel", "Inserts"])("replaces one inspector slot in place from %s with a fresh instance, not a bulk insert", async tab => {
  await select("B"); await select("C", { ctrlKey: true });
  const strip = host.querySelector(".inspector-strip")!;
  await click(strip.querySelector(".inserts-add-btn")!);
  await chooseInsert(document.querySelector(".plugin-catalog-browser")!, "Modulation", "Chorus");
  const previous = project.tracks.find(item => item.track_id === "C")!.effects[0];
  if (tab === "Inserts") {
    await click(Array.from(host.querySelectorAll('.ci-tabs [role="tab"]')).find(item => item.textContent === tab)!);
  }
  await click(host.querySelector(tab === "Channel" ? ".inspector-strip .insert-replace" : ".ci-insert-replace")!);
  expect(document.querySelector(".plugin-catalog-browser")?.textContent).toContain("No plug-in");
  await chooseInsert(document.querySelector(".plugin-catalog-browser")!, "Reverb", "Reverb");
  const commands = (edits[1].args.batch as Batch).commands;
  expect(edits[1].args.baseRevision).toBe(1);
  expect(commands).toEqual([
    { kind: "remove_effect", payload: { track: "C", instance: previous.id } },
    { kind: "insert_effect", payload: { track: "C", instance: expect.not.stringMatching(previous.id), at: 0, plugin_id: "builtin:float.reverb" } },
  ]);
});

it("uses the same bulk insertion policy from the inspector and global catalog", async () => {
  await select("B"); await select("C", { ctrlKey: true });
  await click(Array.from(host.querySelectorAll('.ci-tabs [role="tab"]')).find(tab => tab.textContent === "Inserts")!);
  await click(host.querySelector(".ci-panel .plugin-insert-add")!);
  const picker = document.querySelector('[role="dialog"][aria-label="Effect browser"]')!;
  await chooseInsert(picker, "Modulation", "Chorus");
  expect((edits[0].args.batch as Batch).commands.filter(c => c.kind === "insert_effect").map(c => c.payload.track)).toEqual(["B", "C"]);

  const original = vi.mocked(invoke).getMockImplementation()!;
  vi.mocked(invoke).mockImplementation(async (command, args) => command === "get_plugin_catalog" ? { plugins: [{ id: "builtin:float.eq", backend: "builtin", name: "Test global effect", role: "midi_effect", available: true, enabled: true, bundle_path: null }], status: { phase: "ready", worker_running: false, scan_id: 1, discovered: 1, stage: null, error: null, pass_index: 1, remaining_bundles: 0, stop_reason: null, catalog_revision: 1 } } : original(command, args));
  await select("B"); await select("Return", { ctrlKey: true });
  await act(async () => host.dispatchEvent(new KeyboardEvent("keydown", { bubbles: true, key: ",", ctrlKey: true })));
  await click(Array.from(document.querySelectorAll<HTMLElement>('.settings-modal-shell [role="tab"]')).find(el => el.textContent?.includes("Plugins"))!);
  await click(document.querySelector(".btn-insert-plugin")!);
  expect((edits[1]?.args.batch as Batch | undefined)?.commands.filter(c => c.kind === "insert_effect").map(c => c.payload.track)).toEqual(["B"]);
});

it("refreshes the open effect picker for a same-count catalog revision without editing the project", async () => {
  const original = vi.mocked(invoke).getMockImplementation()!;
  let name = "Old scanned effect";
  let id = "vst3:old";
  let revision = 2;
  vi.mocked(invoke).mockImplementation(async (command, args) => command === "get_plugin_catalog" ? {
    plugins: [{ id, backend: "vst3", name, role: "effect", available: true, enabled: true, bundle_path: null }],
    status: { phase: "timed_out", worker_running: true, scan_id: 1, discovered: 1, stage: "validating", error: null, pass_index: 2, remaining_bundles: 2, stop_reason: null, catalog_revision: revision },
  } : original(command, args));
  await act(async () => root.render(<I18nProvider initialLanguage="en"><App skipProjectStart pluginCatalogVersion="revision-2" /></I18nProvider>));
  await select("B");
  await click(Array.from(host.querySelectorAll('.ci-tabs [role="tab"]')).find(tab => tab.textContent === "Inserts")!);
  await click(host.querySelector(".ci-panel .plugin-insert-add")!);
  const picker = document.querySelector('[role="dialog"][aria-label="Effect browser"]')!;
  await click(picker.querySelector('.catalog-pane button[title="VST3"]')!);
  expect(picker.textContent).toContain("Old scanned effect");
  name = "New scanned effect"; id = "vst3:new"; revision = 3;
  await act(async () => root.render(<I18nProvider initialLanguage="en"><App skipProjectStart pluginCatalogVersion="revision-3" /></I18nProvider>));
  expect(document.querySelector('[role="dialog"][aria-label="Effect browser"]')).toBe(picker);
  expect(picker.textContent).toContain("New scanned effect");
  expect(picker.textContent).not.toContain("Old scanned effect");
  expect(project.revision).toBe(0);
  expect(edits).toHaveLength(0);
});

it("prunes deleted tracks and clears selection when project identity changes even with reused track IDs", async () => {
  await select("B"); await select("C", { ctrlKey: true });
  const now = Date.now();
  vi.spyOn(Date, "now").mockReturnValue(now + 1000);
  project.tracks = project.tracks.filter(t => t.track_id !== "C"); project.revision++;
  await act(async () => { window.dispatchEvent(new Event("focus")); });
  expect(host.querySelectorAll(".track-header").length).toBe(4);
  expect(host.querySelectorAll(".track-header.selected").length).toBe(1);
  expect(header("B").getAttribute("aria-current")).toBe("true");
  vi.mocked(Date.now).mockReturnValue(now + 2000);
  project.project_path = "/test/other.floatproj"; project.revision++;
  await act(async () => { window.dispatchEvent(new Event("focus")); });
  expect(host.querySelectorAll(".track-header.selected").length).toBe(0);
  expect(host.querySelectorAll('.track-header[aria-current="true"]').length).toBe(0);
});

it("duplicates the selected set when the focused track was toggled out of selection", async () => {
  await select("B"); await select("C", { ctrlKey: true }); await select("C", { ctrlKey: true });
  expect(host.querySelectorAll(".track-header.selected").length).toBe(1);
  expect(header("C").getAttribute("aria-current")).toBe("true");
  await act(async () => header("C").dispatchEvent(new KeyboardEvent("keydown", { bubbles: true, key: "d", ctrlKey: true })));
  expect(edits[0]).toEqual({ command: "duplicate_tracks", args: { trackIds: ["B"], baseRevision: 0 } });
});
