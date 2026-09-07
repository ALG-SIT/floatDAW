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
  HTMLElement.prototype.setPointerCapture = vi.fn();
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
const pointer = (type: string, x: number) => container.dispatchEvent(new MouseEvent(type, { bubbles: true, clientX: x, clientY: 10 }));
it.each([[100, 400], [400, 100]])("commits the release coordinate without waiting for move state (%s to %s)", async (start, end) => {
  await act(async () => { pointer("pointerdown", start); });
  await act(async () => { pointer("pointermove", 200); pointer("pointerup", end); });
  const first = apply.mock.calls[0][0].commands[0].payload;
  apply.mockClear();
  await act(async () => { pointer("pointerdown", start); });
  await act(async () => { pointer("pointermove", end); });
  await act(async () => { pointer("pointerup", end); });
  expect(apply.mock.calls[0][0].commands[0].payload).toEqual(first);
  expect(first.enabled).toBe(true);
  expect(first.end_sample).toBeGreaterThan(first.start_sample);
});
it("does not enable a zero-length loop on a ruler click", async () => {
  await act(async () => { pointer("pointerdown", 100); pointer("pointerup", 100); });
  expect(apply).not.toHaveBeenCalled();
});
it("shows marker names without hovering", () => {
  expect(container.querySelector(".timeline-marker")?.textContent).toBe("Intro");
});
it("cancels native wheel defaults without a passive React listener", async () => {
  const event = new WheelEvent("wheel", { bubbles: true, cancelable: true, ctrlKey: true, deltaY: -10 });
  await act(async () => container.dispatchEvent(event));
  expect(event.defaultPrevented).toBe(true);
});
