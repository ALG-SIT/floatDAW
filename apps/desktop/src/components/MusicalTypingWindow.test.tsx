// @vitest-environment jsdom
import React, { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { MusicalTypingHost, MusicalTypingPage, sequential, type MusicalTypingWindowProps } from "./MusicalTypingWindow";
vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn(async () => undefined) }));
vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn() }));
vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
let host: HTMLDivElement, root: Root;
let props: MusicalTypingWindowProps;
const listeners = new Map<string, Array<(event: { payload: unknown }) => void>>();
const settle = () => act(async () => { await new Promise(resolve => setTimeout(resolve, 0)); });
const emit = async (name: string, payload: unknown) => { await act(async () => { for (const handler of listeners.get(name) ?? []) handler({ payload }); }); };
const notes = () => vi.mocked(invoke).mock.calls.filter(([command]) => command === "trigger_instrument_note" || command === "inject_midi");
const lastState = () => (vi.mocked(invoke).mock.calls.filter(([command]) => command === "musical_typing_state").at(-1)?.[1] as { state: Record<string, unknown> } | undefined)?.state;
beforeEach(() => {
  vi.mocked(invoke).mockClear(); listeners.clear();
  vi.mocked(listen).mockImplementation((async (name: string, handler: (event: { payload: unknown }) => void) => {
    listeners.set(name, [...(listeners.get(name) ?? []), handler]);
    return () => listeners.set(name, (listeners.get(name) ?? []).filter(h => h !== handler));
  }) as never);
  host = document.createElement("div"); document.body.append(host); root = createRoot(host);
  props = { trackId: "track1", trackName: "Keys", instanceId: "synth1", instrumentName: "Float Piano", recordingSession: null, onClose: vi.fn() };
});
afterEach(async () => { await act(async () => root.unmount()); host.remove(); });
const render = async () => { await act(async () => root.render(<MusicalTypingHost {...props} />)); await settle(); };
const down = async (key: string) => { await act(async () => { window.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true })); }); };
const typed = (down: boolean, key: string, code: string) => ({ kind: "key", down, key, code, repeat: false, meta: false, ctrl: false, alt: false, shift: false });

it("opens its own OS window, draws nothing in the DAW window and auditions the selected instrument", async () => {
  await render();
  expect(invoke).toHaveBeenCalledWith("open_musical_typing", { title: expect.any(String) });
  expect(host.innerHTML).toBe("");
  expect(lastState()).toMatchObject({ target: "Keys · Float Piano", playable: true, canArm: false, octave: 4, velocity: 96, activeNotes: [] });
  await down("a");
  expect(notes().at(-1)).toEqual(["trigger_instrument_note", { instanceId: "synth1", note: 60, velocity: 96 }]);
  expect(lastState()).toMatchObject({ activeNotes: [60] });
  await act(async () => window.dispatchEvent(new KeyboardEvent("keyup", { key: "a" })));
  expect(notes().at(-1)).toEqual(["trigger_instrument_note", { instanceId: "synth1", note: 60, velocity: 0 }]);
});

it("plays and controls through input relayed from the keyboard window", async () => {
  await render();
  await emit("float://musical-typing/input", { kind: "press", key: "s" });
  expect(notes().at(-1)).toEqual(["trigger_instrument_note", { instanceId: "synth1", note: 62, velocity: 96 }]);
  await emit("float://musical-typing/input", { kind: "release", key: "s" });
  expect(notes().at(-1)).toEqual(["trigger_instrument_note", { instanceId: "synth1", note: 62, velocity: 0 }]);
  await emit("float://musical-typing/input", { kind: "octave", delta: 1 });
  await emit("float://musical-typing/input", { kind: "velocity", delta: -1 });
  expect(lastState()).toMatchObject({ octave: 5, velocity: 88 });
  // A key typed in the keyboard window behaves like the same key in the DAW window.
  await emit("float://musical-typing/input", typed(true, "a", "KeyA"));
  expect(notes().at(-1)).toEqual(["trigger_instrument_note", { instanceId: "synth1", note: 72, velocity: 88 }]);
  await emit("float://musical-typing/input", { kind: "blur" });
  expect(notes().at(-1)).toEqual(["trigger_instrument_note", { instanceId: "synth1", note: 72, velocity: 0 }]);
});

it("resends the state when the keyboard window becomes ready", async () => {
  await render(); const before = vi.mocked(invoke).mock.calls.filter(([command]) => command === "musical_typing_state").length;
  await emit("float://musical-typing/input", { kind: "ready" });
  expect(vi.mocked(invoke).mock.calls.filter(([command]) => command === "musical_typing_state").length).toBe(before + 1);
});

it("follows an OS close and hides the window when the DAW closes it", async () => {
  await render();
  await emit("float://musical-typing/closed", null);
  expect(props.onClose).toHaveBeenCalledTimes(1);
  await act(async () => root.render(null)); await settle();
  expect(invoke).toHaveBeenLastCalledWith("close_musical_typing", undefined);
  expect(listeners.get("float://musical-typing/input")).toHaveLength(0);
});

it("releases notes on target replacement and unmount", async () => {
  await render(); await down("s"); props = { ...props, trackId: "track2", instanceId: "synth2" }; await render();
  expect(notes().at(-1)).toEqual(["trigger_instrument_note", { instanceId: "synth1", note: 62, velocity: 0 }]);
  await down("d"); await act(async () => root.render(null));
  expect(notes().at(-1)).toEqual(["trigger_instrument_note", { instanceId: "synth2", note: 64, velocity: 0 }]);
});

it("disables playback without an enabled instrument", async () => {
  props.instanceId = null; await render(); await down("a");
  await emit("float://musical-typing/input", { kind: "press", key: "a" });
  expect(notes()).toHaveLength(0); expect(lastState()).toMatchObject({ playable: false, canArm: false });
});

it("injects into active MIDI recording once, without duplicate audition", async () => {
  props.recordingSession = "take1"; await render(); await down("a");
  expect(notes()).toEqual([["inject_midi", { events: [{ at_ms: null, sample_offset: null, status: 144, data1: 60, data2: 96 }] }]]);
  await act(async () => window.dispatchEvent(new KeyboardEvent("keyup", { key: "a" })));
  expect(notes().at(-1)).toEqual(["inject_midi", { events: [{ at_ms: null, sample_offset: null, status: 128, data1: 60, data2: 0 }] }]);
});

it("keyboard window draws the state and relays screen keys and typed keys", async () => {
  await act(async () => root.render(<MusicalTypingPage />)); await settle();
  expect(invoke).toHaveBeenLastCalledWith("musical_typing_input", { input: { kind: "ready" } });
  await emit("float://musical-typing/state", { target: "Keys · Float Piano", playable: true, recording: false, canArm: true, error: false, octave: 4, velocity: 96, sustain: false, activeNotes: [60] });
  expect(host.textContent).toContain("Keys · Float Piano"); expect(host.querySelectorAll(".musical-typing-keys kbd").length).toBe(18);
  // No in-page title bar or close button: the OS window chrome closes it.
  expect(host.querySelector("header")).toBeNull();
  const first = host.querySelector<HTMLButtonElement>(".musical-typing-keys button")!;
  expect(first.className).toContain("pressed");
  await act(async () => { first.dispatchEvent(new Event("pointerdown", { bubbles: true, cancelable: true })); });
  expect(invoke).toHaveBeenLastCalledWith("musical_typing_input", { input: { kind: "press", key: "a" } });
  await act(async () => first.dispatchEvent(new Event("pointercancel", { bubbles: true })));
  expect(invoke).toHaveBeenLastCalledWith("musical_typing_input", { input: { kind: "release", key: "a" } });
  const tab = new KeyboardEvent("keydown", { key: "Tab", code: "Tab", bubbles: true, cancelable: true });
  await act(async () => { window.dispatchEvent(tab); });
  expect(tab.defaultPrevented).toBe(true);
  expect(invoke).toHaveBeenLastCalledWith("musical_typing_input", { input: typed(true, "Tab", "Tab") });
  vi.mocked(invoke).mockClear();
  await act(async () => { window.dispatchEvent(new KeyboardEvent("keydown", { key: "a", isComposing: true })); });
  expect(invoke).not.toHaveBeenCalled();
});

it("sends each channel in order, waiting for the previous call even when it fails", async () => {
  const order: string[] = [];
  let releaseFirst!: () => void;
  const send = sequential(async (value: string) => {
    if (value === "press") await new Promise<void>((_, reject) => { releaseFirst = () => reject(new Error("lost")); });
    order.push(value);
  });
  void send("press");
  const last = send("release");
  await new Promise(resolve => setTimeout(resolve, 0));
  expect(order).toEqual([]);
  releaseFirst();
  await last;
  expect(order).toEqual(["release"]);
});
