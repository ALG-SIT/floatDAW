// @vitest-environment jsdom
import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { invoke } from "@tauri-apps/api/core";
import { MidiExportDialog } from "./MidiExportDialog";
import type { TrackDetail } from "../types";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));
const mockInvoke = vi.mocked(invoke);
const track = (id: string, name: string, mute: boolean): TrackDetail => ({
  track_id: id, name, mute, kind: "midi", solo: false, gain_db: 0, pan: 0, effects: [], plugin_health: [], automation: [], clips: [],
});
let host: HTMLDivElement;
let root: ReturnType<typeof createRoot>;
const tracks = [track("a", "Piano", false), track("b", "Bass", true), { ...track("c", "Audio", false), kind: "audio" as const }];
const show = (visibleTracks = tracks) => act(async () => root.render(<MidiExportDialog tracks={visibleTracks} trackColors={{}} onClose={() => undefined} />));
const button = (label: string) => Array.from(host.querySelectorAll("button")).find(item => item.textContent === label)!;
const send = () => act(async () => host.querySelector("form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true })));

beforeEach(() => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  host = document.createElement("div");
  document.body.append(host);
  root = createRoot(host);
  mockInvoke.mockReset();
});
afterEach(async () => {
  await act(async () => root.unmount());
  host.remove();
  vi.unstubAllGlobals();
});

describe("MIDI export dialog", () => {
  it("enables muted rows and includes their IDs when the switch is on", async () => {
    mockInvoke.mockImplementation(async command => {
      if (command === "plugin:dialog|save") return "/scratch/song.mid";
      throw "nothing_to_export";
    });
    await show();
    const bass = host.querySelector<HTMLInputElement>('[aria-label="Bass"]')!;
    expect(bass.disabled).toBe(true);
    expect(bass.checked).toBe(false);
    expect(host.querySelector('[aria-label="Audio"]')).toBeNull();
    await act(async () => button("Browse...").click());
    await send();
    expect(mockInvoke).toHaveBeenLastCalledWith("export_midi", {
      outputPath: "/scratch/song.mid", trackIds: ["a"], rangeKind: "all", includeMuted: false, overwrite: true,
    });
    await act(async () => host.querySelector<HTMLInputElement>('[role="switch"]')!.click());
    expect(bass.disabled).toBe(false);
    expect(bass.checked).toBe(true);
    await send();
    expect(mockInvoke).toHaveBeenLastCalledWith("export_midi", {
      outputPath: "/scratch/song.mid", trackIds: ["a", "b"], rangeKind: "all", includeMuted: true, overwrite: true,
    });
  });

  it("adds new unmuted tracks without reselecting existing choices or selecting new muted tracks", async () => {
    const checkbox = (name: string) => host.querySelector<HTMLInputElement>(`[aria-label="${name}"]`)!;
    await show();
    await act(async () => checkbox("Piano").click());
    await show([...tracks, track("d", "Keys", false), track("e", "Muted Keys", true)]);
    expect(checkbox("Piano").checked).toBe(false);
    expect(checkbox("Keys").checked).toBe(true);
    await act(async () => host.querySelector<HTMLInputElement>('[role="switch"]')!.click());
    expect(checkbox("Muted Keys").checked).toBe(false);
  });

  it("asks once inline before replacing a manually entered path", async () => {
    mockInvoke.mockRejectedValueOnce("output_exists").mockResolvedValueOnce({ tracks: [{ track_id: "a" }], notes: 3 });
    await show();
    const path = host.querySelector<HTMLInputElement>("#midi-export-path")!;
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(path, "/scratch/song.mid");
      path.dispatchEvent(new Event("input", { bubbles: true }));
    });
    await send();
    const attempted = { outputPath: "/scratch/song.mid", trackIds: ["a"], rangeKind: "all", includeMuted: false, overwrite: false };
    expect(mockInvoke).toHaveBeenNthCalledWith(1, "export_midi", attempted);
    expect(document.activeElement).toBe(button("Cancel"));
    await act(async () => button("Replace file").click());
    expect(mockInvoke).toHaveBeenNthCalledWith(2, "export_midi", { ...attempted, overwrite: true });
    expect(mockInvoke).toHaveBeenCalledTimes(2);
    expect(document.activeElement?.textContent).toBe("Close");
    expect(host.querySelector('[role="status"]')?.textContent).toBe("Exported: 1 tracks, 3 notes");
  });
});
