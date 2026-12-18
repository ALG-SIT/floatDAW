// @vitest-environment jsdom
import React, { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import App from "./App";
import { registerEditorZoom } from "./editorZoom";
import { I18nProvider } from "./i18n";
import type { DesktopState, TrackDetail } from "./types";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));
vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn(async () => () => {}) }));
const { zoom, fit } = vi.hoisted(() => ({ zoom: vi.fn(), fit: vi.fn() }));
vi.mock("./Timeline", async () => {
  const { forwardRef, useImperativeHandle } = await import("react");
  return { default: forwardRef((_props, ref) => {
    useImperativeHandle(ref, () => ({ zoom, fit }));
    return null;
  }) };
});
vi.mock("./components/SpectrumAnalyzer", () => ({ default: () => null }));
vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);

let root: Root;
let host: HTMLDivElement;
let project: DesktopState;
let playing = false;
const calls: Array<{ command: string; args: unknown }> = [];
const listeners = new Map<string, Array<(event: { payload: unknown }) => void>>();
const track = (name: string, kind: TrackDetail["kind"] = "midi"): TrackDetail => ({ track_id: name, name, kind, mute: false, solo: false, gain_db: 0, pan: 0, effects: [], plugin_health: [], automation: [], clips: [] });
const transportCalls = () => calls.filter(c => c.command === "transport_toggle");
const togglesSeen = new Map<string, boolean>();
let ackGate: Promise<void> | null = null;
let failNext = 0;
const liveTickets = new Set<string>();
let ticketCount = 0;

beforeEach(async () => {
  calls.length = 0; listeners.clear(); playing = false; togglesSeen.clear(); ackGate = null; failNext = 0; liveTickets.clear(); ticketCount = 0;
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  localStorage.clear();
  vi.stubGlobal("ResizeObserver", class { observe() {} disconnect() {} unobserve() {} });
  vi.stubGlobal("IntersectionObserver", class { observe() {} disconnect() {} unobserve() {} });
  vi.stubGlobal("matchMedia", () => ({ matches: false, addEventListener() {}, removeEventListener() {} }));
  HTMLElement.prototype.scrollIntoView = vi.fn();
  project = {
    project_path: "/test/usability.floatproj", revision: 0, load_notice: null, has_unsaved_changes: false,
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
    if (command === "apply_batch") {
      const batch = (args as { batch: { commands: Array<{ kind: string; payload: { id: string; kind: TrackDetail["kind"]; name: string } }> } }).batch;
      const next = structuredClone(project);
      for (const entry of batch.commands) if (entry.kind === "add_track") next.tracks.push({ ...track(entry.payload.name, entry.payload.kind), track_id: entry.payload.id });
      project = { ...next, revision: next.revision + 1 };
      return { opaque: true };
    }
    if (command === "transport_register") { const t = `t${++ticketCount}`; liveTickets.add(t); return t; }
    if (command === "transport_release") { liveTickets.delete((args as { ticket: string }).ticket); return null; }
    if (command === "transport_toggle") {
      // Backend model: registered ticket required, decide + flip atomically, idempotent by request id.
      const id = (args as { requestId: string }).requestId;
      if (!liveTickets.has(id.split(":")[0])) throw new Error("unknown ticket");
      if (failNext > 0) { failNext -= 1; throw new Error("engine busy"); }
      if (!togglesSeen.has(id)) { playing = !playing; togglesSeen.set(id, playing); }
      const result = { playing: togglesSeen.get(id)!, position_sample: 0, loop_enabled: false, loop_start: 0, loop_end: 0 };
      if (ackGate) await ackGate;
      return result;
    }
    if (command === "transport_control") {
      const action = (args as { action: { action: string } }).action.action;
      if (action === "play") playing = true; if (action === "stop") playing = false;
      return { playing, position_sample: 0, loop_enabled: false, loop_start: 0, loop_end: 0 };
    }
    return null;
  });
  host = document.createElement("div"); document.body.append(host); root = createRoot(host);
  await act(async () => root.render(<I18nProvider initialLanguage="en"><App skipProjectStart /></I18nProvider>));
});
afterEach(async () => { await act(async () => root.unmount()); host.remove(); vi.restoreAllMocks(); vi.unstubAllGlobals(); });

const press = async (target: EventTarget, init: KeyboardEventInit = {}) => {
  const event = new KeyboardEvent("keydown", { bubbles: true, cancelable: true, code: "Space", key: " ", ...init });
  await act(async () => { target.dispatchEvent(event); await new Promise(resolve => setTimeout(resolve, 5)); });
  return event;
};

const windowCalls = () => calls.filter(c => c.command === "open_musical_typing" || c.command === "close_musical_typing").map(c => c.command);
const emit = async (name: string, payload: unknown) => {
  await act(async () => { for (const handler of listeners.get(name) ?? []) handler({ payload }); await new Promise(resolve => setTimeout(resolve, 5)); });
};

it("routes the View menu zoom actions to the timeline", async () => {
  zoom.mockClear(); fit.mockClear();
  await emit("float://native-menu-action", "view.zoom_in");
  await emit("float://native-menu-action", "view.zoom_out");
  await emit("float://native-menu-action", "view.zoom_fit");
  expect(zoom.mock.calls).toEqual([[1 / 1.2], [1.2]]);
  expect(fit).toHaveBeenCalledOnce();
});

it("keeps a focused editor as the zoom target when the palette takes focus", async () => {
  const editor = document.createElement("div");
  const child = document.createElement("button");
  editor.append(child); host.append(editor);
  const handleZoom = vi.fn();
  const unregister = registerEditorZoom(editor, handleZoom);
  child.focus();
  await emit("float://native-menu-action", "view.zoom_in");
  await press(child, { key: "k", code: "KeyK", metaKey: true });
  const fitOption = Array.from(host.querySelectorAll<HTMLElement>('[role="option"]')).find(option => option.textContent?.includes("Zoom to Fit"));
  await click(fitOption!);
  expect(handleZoom.mock.calls).toEqual([["in"], ["fit"]]);
  unregister();
  child.focus();
  fit.mockClear();
  await emit("float://native-menu-action", "view.zoom_fit");
  expect(fit).toHaveBeenCalledOnce();
});

it("routes vertical zoom from Option/Alt +/−, the View menu, and the palette only to a focused editor", async () => {
  const editor = document.createElement("div");
  const child = document.createElement("button");
  editor.append(child); host.append(editor);
  const handleZoom = vi.fn();
  const unregister = registerEditorZoom(editor, handleZoom);
  zoom.mockClear(); fit.mockClear();
  child.focus();
  const zoomIn = await press(child, { key: "≠", code: "Equal", altKey: true });
  expect(zoomIn.defaultPrevented).toBe(true);
  // Windows/Linux report Alt+= with the plain key; it must not fall through to horizontal zoom.
  await press(child, { key: "=", code: "Equal", altKey: true });
  await press(child, { key: "–", code: "Minus", altKey: true });
  await press(child, { key: "+", code: "Equal", shiftKey: true });
  await emit("float://native-menu-action", "view.zoom_in_vertical");
  await emit("float://native-menu-action", "view.zoom_out_vertical");
  await press(child, { key: "k", code: "KeyK", metaKey: true });
  const option = (label: string) => Array.from(host.querySelectorAll<HTMLElement>('[role="option"]')).find(item => item.textContent?.includes(label));
  // jsdom is not macOS, so the hint uses the Alt spelling (⌥= on a Mac).
  expect(option("Zoom In Vertically")?.textContent).toContain("Alt+=");
  expect(option("Zoom Out Vertically")?.textContent).toContain("Alt+−");
  await click(option("Zoom Out Vertically")!);
  expect(handleZoom.mock.calls).toEqual([["inY"], ["inY"], ["outY"], ["in"], ["inY"], ["outY"], ["outY"]]);
  expect(zoom).not.toHaveBeenCalled();
  // Outside the piano roll the arrangement keeps its lane height and the palette items are disabled.
  unregister();
  child.focus();
  await press(child, { key: "≠", code: "Equal", altKey: true });
  await emit("float://native-menu-action", "view.zoom_in_vertical");
  expect(zoom).not.toHaveBeenCalled();
  expect(fit).not.toHaveBeenCalled();
  await press(child, { key: "k", code: "KeyK", metaKey: true });
  expect(option("Zoom In Vertically")?.getAttribute("aria-disabled")).toBe("true");
});

it("sets the count-in from the command palette with the metronome menu's recording guard", async () => {
  await press(document.body, { key: "k", code: "KeyK", metaKey: true });
  const options = () => Array.from(host.querySelectorAll<HTMLElement>('[role="option"]')).filter(item => item.textContent?.includes("Count-in:"));
  expect(options().map(item => item.textContent?.match(/Count-in: (None|\d bars?)/)?.[0])).toEqual(["Count-in: None", "Count-in: 1 bar", "Count-in: 2 bars"]);
  await click(options()[2]);
  expect(calls.filter(call => call.command === "arm_recording").map(call => call.args)).toEqual([{ track: null, inputSource: null, countInBars: 2 }]);
  expect(host.querySelector('[data-testid="command-palette"]')).toBeNull();

  project.recording.recording = true;
  await act(async () => root.unmount());
  root = createRoot(host);
  await act(async () => root.render(<I18nProvider initialLanguage="en"><App skipProjectStart /></I18nProvider>));
  calls.length = 0;
  await press(document.body, { key: "k", code: "KeyK", metaKey: true });
  expect(options()).toHaveLength(3);
  expect(options().every(item => item.getAttribute("aria-disabled") === "true")).toBe(true);
  await click(options()[1]);
  expect(calls.some(call => call.command === "arm_recording")).toBe(false);
});

const metronomeButton = () => host.querySelector<HTMLButtonElement>(".transport-metronome")!;
const openMetronomeMenu = async () => {
  await act(async () => metronomeButton().dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true, button: 2 })));
  const menu = document.querySelector<HTMLElement>('.metronome-menu[role="menu"]');
  expect(menu).not.toBeNull();
  return menu!;
};

it("moves metronome settings and count-in to its keyboard-operable context menu", async () => {
  const menu = await openMetronomeMenu();
  const checkbox = menu.querySelector<HTMLElement>('[role="menuitemcheckbox"]')!;
  const [off, oneBar] = menu.querySelectorAll<HTMLButtonElement>('[role="menuitemradio"]');
  expect(document.activeElement).toBe(checkbox);
  expect(checkbox.getAttribute("aria-checked")).toBe("false");
  expect(checkbox.textContent).toBe("Metronome");
  expect(off.getAttribute("aria-checked")).toBe("true");
  await press(checkbox, { key: " " });
  expect(transportCalls()).toHaveLength(0);
  await press(checkbox, { key: "ArrowDown" });
  expect(document.activeElement).toBe(off);
  await press(off, { key: "ArrowDown" });
  expect(document.activeElement).toBe(oneBar);
  await click(oneBar);
  expect(calls.find(call => call.command === "arm_recording")?.args).toEqual({ track: null, inputSource: null, countInBars: 1 });
  expect(document.body.contains(menu)).toBe(false);
  expect(document.activeElement).toBe(metronomeButton());
  expect(host.querySelector(".transport-options")).toBeNull();
});

it("keeps count-in locked while recording and opens the audio settings", async () => {
  // Mount against a project that is already recording, so the menu reads the live view.
  project.recording.recording = true;
  await act(async () => root.unmount());
  root = createRoot(host);
  await act(async () => root.render(<I18nProvider initialLanguage="en"><App skipProjectStart /></I18nProvider>));
  const menu = await openMetronomeMenu();
  const items = menu.querySelectorAll<HTMLButtonElement>('[role="menuitemradio"]');
  expect(items).toHaveLength(3);
  expect(Array.from(items).every(item => item.getAttribute("aria-disabled") === "true")).toBe(true);
  await click(items[1]);
  expect(calls.some(call => call.command === "arm_recording")).toBe(false);
  // 音量はメトロノームのポップオーバーにある（設定の音声タブには置かない）。
  const slider = menu.querySelector<HTMLInputElement>('input[aria-label="Volume"]');
  expect(slider).not.toBeNull();
  calls.length = 0;
  await act(async () => {
    slider!.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowUp", bubbles: true, cancelable: true }));
    slider!.dispatchEvent(new KeyboardEvent("keyup", { key: "ArrowUp", bubbles: true, cancelable: true }));
  });
  // 鳴っているクリックへ即時反映し、確定時に（適用なしで）設定へ保存する。
  const metronomeCalls = calls.filter(call => call.command === "set_metronome");
  expect(metronomeCalls.length).toBeGreaterThanOrEqual(1);
  expect((metronomeCalls[0].args as { volume: number }).volume).toBeGreaterThan(0.7);
  const saved = calls.filter(call => call.command === "set_app_settings");
  expect(saved).toHaveLength(1);
  expect(saved[0].args).toMatchObject({ applyAudio: false });
  expect((saved[0].args as { settings: { audio: { metronome_volume: number } } }).settings.audio.metronome_volume).toBeGreaterThan(0.7);

  const settings = menu.querySelector<HTMLButtonElement>('[role="menuitem"]')!;
  await click(settings);
  const shell = document.querySelector(".settings-modal-shell")!;
  expect(shell.querySelector('[role="tab"][aria-selected="true"]')?.textContent).toContain("Audio");
  expect(shell.querySelector('[aria-label="Default Metronome Volume"]')).toBeNull();
  expect(shell.querySelector("#settings-audio-panel .knob-body")).toBeNull();
});

it("pressing the metronome button while its menu is open only closes the menu", async () => {
  const menu = await openMetronomeMenu();
  calls.length = 0;
  await act(async () => {
    metronomeButton().dispatchEvent(new PointerEvent("pointerdown", { bubbles: true, cancelable: true, button: 0 }));
    metronomeButton().click();
  });
  expect(document.body.contains(menu)).toBe(false);
  expect(calls.some(call => call.command === "set_metronome")).toBe(false);
  // The next ordinary click toggles again.
  await act(async () => {
    metronomeButton().dispatchEvent(new PointerEvent("pointerdown", { bubbles: true, cancelable: true, button: 0 }));
    metronomeButton().click();
  });
  expect(calls.filter(call => call.command === "set_metronome")).toHaveLength(1);
});

it("closes the metronome context menu with Escape and returns focus", async () => {
  await press(metronomeButton(), { key: "F10", shiftKey: true });
  const menu = document.querySelector<HTMLElement>(".metronome-menu")!;
  expect(menu).not.toBeNull();
  await press(document.activeElement!, { key: "Escape" });
  expect(menu.isConnected).toBe(false);
  expect(document.activeElement).toBe(metronomeButton());
});

it("shows saved text only in the status bar and labels track automation with an icon", () => {
  expect(host.querySelector(".brand-row [role=status]")).toBeNull();
  expect(host.querySelector(".status-save")?.textContent).toBe("Saved");
  const automation = host.querySelector<HTMLButtonElement>('[data-testid="automation-toggle"]')!;
  expect(automation.title).toBe("Toggle Automation Lane");
  expect(automation.getAttribute("aria-label")).toContain(automation.title);
  expect(automation.textContent).not.toBe("A");
  expect(automation.querySelector('[data-icon="automation"]')).not.toBeNull();
});

it("Cmd+Shift+K toggles the Musical Typing window without taking Cmd+K or Space", async () => {
  expect(host.querySelector(".musical-typing")).toBeNull();
  expect(host.querySelector(".topbar-actions")?.textContent ?? "").not.toContain("View");
  await press(document.body, { key: "k", code: "KeyK", metaKey: true, shiftKey: true });
  expect(windowCalls()).toEqual(["open_musical_typing"]);
  // The keyboard is a separate OS window, never an overlay inside the DAW window.
  expect(host.querySelector(".musical-typing")).toBeNull();
  expect(localStorage.getItem("float.musicalTyping.open")).toBe("true");
  await press(document.body, { key: "k", code: "KeyK", metaKey: true, shiftKey: true });
  expect(windowCalls()).toEqual(["open_musical_typing", "close_musical_typing"]);
  await press(document.body, { key: "k", code: "KeyK", metaKey: true, shiftKey: true });
  expect(windowCalls()).toEqual(["open_musical_typing", "close_musical_typing", "open_musical_typing"]);
  await press(document.body); expect(transportCalls()).toHaveLength(1);
  await press(document.body, { key: "k", code: "KeyK", metaKey: true });
  expect(host.querySelector('[data-testid="command-palette"]')).not.toBeNull();
});

it("closing the Musical Typing window from the OS title bar closes it in the DAW", async () => {
  await press(document.body, { key: "k", code: "KeyK", metaKey: true, shiftKey: true });
  expect(localStorage.getItem("float.musicalTyping.open")).toBe("true");
  await emit("float://musical-typing/closed", null);
  expect(localStorage.getItem("float.musicalTyping.open")).toBe("false");
  expect(listeners.get("float://musical-typing/input") ?? []).toHaveLength(0);
});

it("keys typed in the Musical Typing window drive DAW shortcuts", async () => {
  await press(document.body, { key: "k", code: "KeyK", metaKey: true, shiftKey: true });
  const key = { kind: "key", key: " ", code: "Space", repeat: false, meta: false, ctrl: false, alt: false, shift: false };
  await emit("float://musical-typing/input", { ...key, down: true });
  await emit("float://musical-typing/input", { ...key, down: false });
  expect(transportCalls()).toHaveLength(1);
  await emit("float://musical-typing/input", { kind: "key", down: true, key: "k", code: "KeyK", repeat: false, meta: true, ctrl: false, alt: false, shift: true });
  expect(localStorage.getItem("float.musicalTyping.open")).toBe("false");
});

it("Space toggles play then stop exactly once each", async () => {
  await press(document.body);
  expect(transportCalls()).toHaveLength(1);
  expect(playing).toBe(true);
  await press(document.body);
  expect(transportCalls()).toHaveLength(2);
  expect(playing).toBe(false);
});

it("Space never toggles from text input, textarea, select or IME composition", async () => {
  for (const tag of ["input", "textarea", "select"]) {
    const el = document.createElement(tag); host.append(el);
    const event = await press(el);
    expect(event.defaultPrevented).toBe(false);
  }
  const input = document.createElement("input"); host.append(input);
  await press(input, { isComposing: true });
  await press(document.body, { isComposing: true });
  await press(document.body, { keyCode: 229 });
  expect(transportCalls()).toHaveLength(0);
});

it("held Space (repeat) toggles once, not per repeat", async () => {
  await press(document.body);
  await press(document.body, { repeat: true });
  await press(document.body, { repeat: true });
  expect(transportCalls()).toHaveLength(1);
});

it("a Space already consumed by a focused control does not toggle transport", async () => {
  const button = document.createElement("button"); host.append(button);
  button.setAttribute("data-space-owner", "");
  await press(button);
  expect(transportCalls()).toHaveLength(0);
});

it("two presses before the first acknowledgement: sent in press order, one at a time; both ids reach the backend as play then stop", async () => {
  let release!: () => void;
  ackGate = new Promise<void>(resolve => { release = resolve; });
  await press(document.body); await press(document.body);
  // First ACK is held: the second physical press is queued (numbered) but NOT yet sent.
  expect(transportCalls()).toHaveLength(1);
  await act(async () => { ackGate = null; release(); await new Promise(r => setTimeout(r, 20)); });
  const ids = transportCalls().map(c => (c.args as { requestId: string }).requestId);
  expect(ids).toHaveLength(2);
  expect(Number(ids[0].split(":").pop())).toBeLessThan(Number(ids[1].split(":").pop()));
  expect(playing).toBe(false); // backend flipped twice: play, stop
});

it("unmount with a press still queued cancels it: never sent, no state update, ticket retired", async () => {
  let release!: () => void;
  ackGate = new Promise<void>(resolve => { release = resolve; });
  await press(document.body); await press(document.body); // first in flight, second queued
  expect(transportCalls()).toHaveLength(1);
  await act(async () => root.render(<div />)); // App unmounts
  await act(async () => { ackGate = null; release(); await new Promise(r => setTimeout(r, 20)); });
  expect(transportCalls()).toHaveLength(1); // the queued press never reached the backend
  expect(liveTickets.size).toBe(0);         // ticket released
});

it("a failed request is retried with the same id and toggles exactly once; the final failure is shown", async () => {
  failNext = 1;
  await press(document.body);
  const ids = transportCalls().map(c => (c.args as { requestId: string }).requestId);
  expect(ids).toHaveLength(2);
  expect(ids[0]).toBe(ids[1]);
  expect(playing).toBe(true);
  failNext = 99;
  await press(document.body);
  expect(transportCalls()).toHaveLength(5); // 3 bounded attempts for the second press
  expect(playing).toBe(true); // nothing committed, no blind inverse
  expect(host.textContent).toContain("engine busy");
});

it("Space still toggles when a focused child stops propagation", async () => {
  const child = document.createElement("div"); child.tabIndex = 0; host.append(child);
  child.addEventListener("keydown", e => e.stopPropagation());
  await press(child);
  expect(transportCalls()).toHaveLength(1);
});

const click = async (element: Element) => { expect(element).toBeTruthy(); await act(async () => element.dispatchEvent(new MouseEvent("click", { bubbles: true }))); };
const openMixer = async () => click(Array.from(host.querySelectorAll<HTMLElement>('.bottom-dock [role="tab"]')).find(el => el.textContent === "Mixer")!);

it("mixer strips have no duplicate button while the track header menu keeps duplication", async () => {
  await openMixer();
  expect(host.querySelectorAll(".channel-strip").length).toBeGreaterThan(0);
  expect(host.querySelector(".channel-strip .strip-duplicate")).toBeNull();
  const header = host.querySelector<HTMLElement>(".track-header")!;
  await act(async () => header.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true })));
  const menu = document.body.querySelector('[role="menu"]')!;
  expect(Array.from(menu.querySelectorAll("button")).some(b => /Duplicate/.test(b.textContent ?? ""))).toBe(true);
});

it("places tempo and chord lane icon toggles in the track-column ruler", async () => {
  const ruler = host.querySelector<HTMLElement>(".track-header-ruler")!;
  const tempo = ruler.querySelector<HTMLButtonElement>('button[aria-label="Tempo map"]');
  const chord = ruler.querySelector<HTMLButtonElement>('button[aria-label="Chords"]');
  expect(tempo).not.toBeNull();
  expect(chord).not.toBeNull();
  expect(tempo!.title).toBe("Tempo map");
  expect(chord!.title).toBe("Chords");
  expect(tempo!.getAttribute("aria-expanded")).toBe("false");
  expect(chord!.getAttribute("aria-expanded")).toBe("false");
  expect(tempo!.querySelector('[data-icon="tempoLane"]')).not.toBeNull();
  expect(chord!.querySelector(".chord-lane-glyph")?.textContent).toBe("C");
  await click(tempo!);
  expect(tempo!.getAttribute("aria-expanded")).toBe("true");
  expect(host.querySelector(".arrangement-grid")!.classList.contains("has-tempo-lane")).toBe(true);
  await click(chord!);
  expect(chord!.getAttribute("aria-expanded")).toBe("true");
  expect(host.querySelector(".arrangement-grid")!.classList.contains("has-chord-lane")).toBe(true);
});

const batches = () => calls.filter(c => c.command === "apply_batch").map(c => (c.args as { batch: { commands: Array<{ kind: string; payload: Record<string, unknown> }> } }).batch.commands);
const chooseMaster = async () => {
  await click(host.querySelector('[data-testid="add-track"]')!);
  await click(document.body.querySelector('[data-testid="add-track-master-choice"]')!);
};

it("add-track offers Master and creates it with exactly one add_track when none exists", async () => {
  await chooseMaster();
  const sent = batches();
  expect(sent).toHaveLength(1);
  expect(sent[0]).toHaveLength(1);
  expect(sent[0][0].kind).toBe("add_track");
  expect(sent[0][0].payload).toMatchObject({ kind: "master", name: "Master" });
  expect(project.tracks.filter(t => t.kind === "master")).toHaveLength(1);
});

it("add-track Master with an existing master issues no command and selects the existing master", async () => {
  project.tracks.push({ ...track("Master", "master"), track_id: "existing-master" });
  await act(async () => { root.unmount(); });
  root = createRoot(host);
  await act(async () => root.render(<I18nProvider initialLanguage="en"><App skipProjectStart /></I18nProvider>));
  await chooseMaster();
  expect(batches()).toHaveLength(0);
  expect(document.body.querySelector('[role="dialog"][aria-labelledby="add-track-title"]')).toBeNull();
  expect(project.tracks.filter(t => t.kind === "master")).toHaveLength(1);
  const masterHeader = Array.from(host.querySelectorAll<HTMLElement>(".track-header")).find(el => el.getAttribute("aria-label")?.startsWith("Master, "))!;
  expect(masterHeader.classList.contains("selected") || masterHeader.getAttribute("aria-current") === "true").toBe(true);
});
