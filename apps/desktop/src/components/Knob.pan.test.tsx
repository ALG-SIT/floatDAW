// @vitest-environment jsdom
import React, { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { I18nProvider } from "../i18n";
import { TrackChannelControls } from "./TrackChannelControls";
import { PAN_ENTRY, formatPan } from "../panUnits";
import type { TrackDetail } from "../types";

// @ts-expect-error React act environment flag
globalThis.IS_REACT_ACT_ENVIRONMENT = true;
vi.mock("./PeakMeter", () => ({ default: () => null }));
let root: Root, node: HTMLDivElement;
const preview = vi.fn(); const commit = vi.fn(); const cancel = vi.fn();
const track = { track_id: "t", name: "T", kind: "midi", mute: false, solo: false, gain_db: 0, pan: 0, effects: [], plugin_health: [], automation: [], clips: [] } as TrackDetail;
async function mount(pan: number) {
  await act(async () => root.render(<I18nProvider initialLanguage="en"><TrackChannelControls track={track} variant="compact" gain={0} pan={pan} mute={false} solo={false} meter={false} busy={false}
    onPreviewGain={() => {}} onCommitGain={() => {}} onCancelGain={() => {}} onPreviewPan={preview} onCommitPan={commit} onCancelPan={cancel} onToggleMute={() => {}} onToggleSolo={() => {}} /></I18nProvider>));
}
beforeEach(() => { preview.mockClear(); commit.mockClear(); cancel.mockClear(); node = document.createElement("div"); document.body.append(node); root = createRoot(node); });
afterEach(async () => { await act(async () => root.unmount()); node.remove(); });
const open = async () => { await act(async () => node.querySelector<HTMLButtonElement>(".knob-value")!.click()); return node.querySelector<HTMLInputElement>(".knob-value-input")!; };
const setValue = (el: HTMLInputElement, v: string) => { Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(el, v); };
const enter = async (el: HTMLInputElement, key = "Enter") => act(async () => { el.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true })); });

describe("strip pan typed entry is an integer -64..63 while the backend stays -1..1", () => {
  it("shows the integer position that the label implies, not a -1..1 decimal", async () => {
    await mount(0.5);
    expect(node.querySelector(".knob-value")!.textContent).toBe("R32");
    expect((await open()).value).toBe("R32");
  });
  it("starts the entry in the same L/C/R notation as the readout", async () => {
    await mount(-0.37);
    expect((await open()).value).toBe("L24");
    await enter(node.querySelector<HTMLInputElement>(".knob-value-input")!, "Escape");
    await mount(0);
    expect((await open()).value).toBe("C");
  });
  it.each([["50", 50 / 63], ["L64", -1], ["R63", 1], ["-100", -1], ["100", 1], ["150", 1], ["-250", -1], ["33.6", 34 / 63], ["-33.4", -33 / 64], ["+20", 20 / 63], ["0", 0]])("commits %s as backend %s exactly once", async (typed, expected) => {
    await mount(0.1);
    const input = await open(); setValue(input, typed);
    await enter(input);
    expect(commit).toHaveBeenCalledTimes(1);
    expect(commit.mock.calls[0][0]).toBeCloseTo(expected, 10);
  });
  it.each(["", "   ", "abc", "1e2x", "NaN", "Infinity"])("ignores %j without commit", async typed => {
    await mount(0.1);
    const input = await open(); setValue(input, typed);
    await enter(input);
    expect(commit).not.toHaveBeenCalled();
  });
  it("does not quantize the existing pan when the display is accepted unchanged", async () => {
    await mount(0.2713);
    await enter(await open());
    expect(preview).not.toHaveBeenCalled();
    expect(commit).not.toHaveBeenCalled();
  });
  it("Escape leaves the value alone and commits nothing", async () => {
    await mount(0.1);
    const input = await open(); setValue(input, "80");
    await enter(input, "Escape");
    expect(commit).not.toHaveBeenCalled();
    expect(node.querySelector(".knob-value-input")).toBeNull();
  });
  it("PAN_ENTRY round trips every integer -100..100", () => {
    for (let n = -100; n <= 100; n++) expect(PAN_ENTRY.fromEntry(PAN_ENTRY.toEntry(n / 100))).toBeCloseTo(n / 100, 10);
    expect(formatPan(0)).toBe("C");
  });
});
