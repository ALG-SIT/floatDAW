// @vitest-environment jsdom
import React, { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { invoke } from "@tauri-apps/api/core";
import { MusicalTypingWindow, type MusicalTypingWindowProps } from "./MusicalTypingWindow";
vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn(async () => undefined) }));
vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
let host: HTMLDivElement, root: Root;
let props: MusicalTypingWindowProps;
beforeEach(() => {
  vi.mocked(invoke).mockClear(); host = document.createElement("div"); document.body.append(host); root = createRoot(host);
  props = { trackId: "track1", trackName: "Keys", instanceId: "synth1", instrumentName: "Float Piano", recordingSession: null, onClose: vi.fn() };
});
afterEach(async () => { await act(async () => root.unmount()); host.remove(); });
const render = async () => { await act(async () => root.render(<MusicalTypingWindow {...props} />)); };
const down = async (key: string) => { await act(async () => { window.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true })); }); };
it("renders a non-modal labeled keyboard and auditions selected instrument", async () => {
  await render(); expect(host.querySelector('[role="dialog"]')?.getAttribute("aria-modal")).toBe("false");
  expect(host.textContent).toContain("Keys · Float Piano"); expect(host.querySelectorAll("kbd").length).toBe(18);
  await down("a"); expect(invoke).toHaveBeenLastCalledWith("trigger_instrument_note", { instanceId: "synth1", note: 60, velocity: 96 });
  await act(async () => window.dispatchEvent(new KeyboardEvent("keyup", { key: "a" })));
  expect(invoke).toHaveBeenLastCalledWith("trigger_instrument_note", { instanceId: "synth1", note: 60, velocity: 0 });
});
it("releases notes on target replacement and unmount", async () => {
  await render(); await down("s"); props = { ...props, trackId: "track2", instanceId: "synth2" }; await render();
  expect(invoke).toHaveBeenLastCalledWith("trigger_instrument_note", { instanceId: "synth1", note: 62, velocity: 0 });
  await down("d"); await act(async () => root.render(null));
  expect(invoke).toHaveBeenLastCalledWith("trigger_instrument_note", { instanceId: "synth2", note: 64, velocity: 0 });
});
it("disables playback without an enabled instrument", async () => {
  props.instanceId = null; await render(); await down("a"); expect(invoke).not.toHaveBeenCalled();
  expect(host.textContent).toContain("enabled instrument"); expect(host.querySelector<HTMLButtonElement>(".musical-typing-keys button")!.disabled).toBe(true);
});
it("injects into active MIDI recording once, without duplicate audition", async () => {
  props.recordingSession = "take1"; await render(); await down("a");
  expect(invoke).toHaveBeenCalledTimes(1); expect(invoke).toHaveBeenLastCalledWith("inject_midi", { events: [{ at_ms: null, sample_offset: null, status: 144, data1: 60, data2: 96 }] });
  await act(async () => window.dispatchEvent(new KeyboardEvent("keyup", { key: "a" })));
  expect(invoke).toHaveBeenLastCalledWith("inject_midi", { events: [{ at_ms: null, sample_offset: null, status: 128, data1: 60, data2: 0 }] });
});
it("screen keys play on pointer down and stop on release/cancel", async () => {
  await render(); const button = host.querySelector<HTMLButtonElement>(".musical-typing-keys button")!; button.setPointerCapture = vi.fn();
  await act(async () => { button.dispatchEvent(new Event("pointerdown", { bubbles: true, cancelable: true })); });
  expect(invoke).toHaveBeenLastCalledWith("trigger_instrument_note", { instanceId: "synth1", note: 60, velocity: 96 });
  await act(async () => button.dispatchEvent(new Event("pointercancel", { bubbles: true })));
  expect(invoke).toHaveBeenLastCalledWith("trigger_instrument_note", { instanceId: "synth1", note: 60, velocity: 0 });
});
