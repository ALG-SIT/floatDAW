// @vitest-environment jsdom
import React, { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import Timeline from "./Timeline";
import { I18nProvider } from "./i18n";

vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn(async () => () => {}) }));
vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn(async () => null) }));
vi.mock("./WebGL2Renderer", () => ({ WebGL2Renderer: class {
  resize() {} draw() {} destroy() {} dispose() {}
} }));

let root: ReturnType<typeof createRoot>;
let container: HTMLElement;
const apply = vi.fn();

beforeEach(async () => {
  apply.mockClear();
  vi.spyOn(HTMLCanvasElement.prototype, "clientWidth", "get").mockReturnValue(1000);
  vi.spyOn(HTMLCanvasElement.prototype, "clientHeight", "get").mockReturnValue(200);
  const host = document.createElement("div"); document.body.append(host);
  root = createRoot(host);
  await act(async () => root.render(<I18nProvider><Timeline
    tracks={[]} markers={[{ id: "intro", name: "Intro", position: { type: "absolute", start: 0 } }]}
    sampleRate={48000} tempoBpm={120} revision={0} playheadSample={0} playing={false}
    selectedClipIds={new Set()} lastSelectedClipId={null} snapMode="off"
    onSnapModeChange={() => {}} onSelectionChange={() => {}} onApplyBatch={apply}
    onApplyInternalBatch={() => {}} onConsolidate={() => {}}
    loopEnabled={false} loopStart={0} loopEnd={0} expandedTrackIds={new Set()} parameterMetadata={[]}
  /></I18nProvider>));
  container = host.querySelector<HTMLElement>(".timeline-container")!;
});
afterEach(async () => { await act(async () => root.unmount()); document.body.innerHTML = ""; vi.restoreAllMocks(); });

const openMarkerMenu = async () => {
  await act(async () => container.querySelector(".timeline-marker")!.dispatchEvent(new MouseEvent("pointerdown", {
    bubbles: true, button: 2, clientX: 120, clientY: 66,
  })));
};
const clickMenuItem = async (name: RegExp) => {
  const item = Array.from(document.querySelectorAll<HTMLElement>('[role="menuitem"]')).find(el => name.test(el.textContent ?? ""))!;
  await act(async () => item.click());
};
const setInput = async (input: HTMLInputElement, value: string) => {
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, value);
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
};

it("renames a marker through an inline popover instead of window.prompt", async () => {
  const prompt = vi.spyOn(window, "prompt");
  await openMarkerMenu();
  expect(document.querySelector('[role="menu"]')).not.toBeNull();
  await clickMenuItem(/rename/i);
  const input = document.querySelector<HTMLInputElement>(".timeline-edit-popover input")!;
  expect(document.activeElement).toBe(input);
  expect(input.value).toBe("Intro");
  await setInput(input, "   ");
  await act(async () => input.form!.requestSubmit());
  expect(document.querySelector(".timeline-edit-error")).not.toBeNull();
  expect(apply).not.toHaveBeenCalled();
  await setInput(input, "Verse");
  await act(async () => input.form!.requestSubmit());
  expect(apply).toHaveBeenCalledWith(expect.objectContaining({
    commands: [{ kind: "rename_marker", payload: { marker_id: "intro", name: "Verse" } }],
  }));
  expect(document.querySelector(".timeline-edit-popover")).toBeNull();
  expect(prompt).not.toHaveBeenCalled();
});

it("cancels the inline marker editor with Escape without applying a command", async () => {
  await openMarkerMenu();
  await clickMenuItem(/rename/i);
  const input = document.querySelector<HTMLInputElement>(".timeline-edit-popover input")!;
  await act(async () => { input.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true })); });
  expect(document.querySelector(".timeline-edit-popover")).toBeNull();
  expect(apply).not.toHaveBeenCalled();
});

it("adds a marker named in an inline popover on double click of the marker lane", async () => {
  const lane = container.querySelector<HTMLElement>(".timeline-marker-lane")!;
  vi.spyOn(lane, "getBoundingClientRect").mockReturnValue({ left: 0, top: 0 } as DOMRect);
  await act(async () => lane.dispatchEvent(new MouseEvent("dblclick", { bubbles: true, clientX: 50, clientY: 30 })));
  const input = document.querySelector<HTMLInputElement>(".timeline-edit-popover input")!;
  await setInput(input, "Chorus");
  await act(async () => input.form!.requestSubmit());
  expect(apply).toHaveBeenCalledWith(expect.objectContaining({
    commands: [expect.objectContaining({ kind: "add_marker", payload: expect.objectContaining({ name: "Chorus" }) })],
  }));
});
