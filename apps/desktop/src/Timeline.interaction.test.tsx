// @vitest-environment jsdom
import React, { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import Timeline, { type TimelineRef } from "./Timeline";
import { I18nProvider } from "./i18n";
import type { ClipDetail, TrackDetail } from "./types";
import { invoke } from "@tauri-apps/api/core";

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
  vi.mocked(invoke).mockReset();
  vi.mocked(invoke).mockResolvedValue(null);
  vi.spyOn(HTMLCanvasElement.prototype, "clientWidth", "get").mockReturnValue(1000);
  vi.spyOn(HTMLCanvasElement.prototype, "clientHeight", "get").mockReturnValue(200);
  HTMLElement.prototype.setPointerCapture = vi.fn();
  SVGElement.prototype.setPointerCapture = vi.fn();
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
const pointer = (type: string, x: number, shiftKey = false) => container.dispatchEvent(new MouseEvent(type, { bubbles: true, clientX: x, clientY: 10, shiftKey }));
const audioClip = (clipId: string, start = 0): ClipDetail => ({
  clip_id: clipId,
  placement: { type: "absolute", start },
  extent: { type: "samples", len: 48_000 },
  content: { type: "audio", value: { media_id: "media", source_start: start, source_len: 48_000, stretch: { type: "none" } } },
  fades: { fade_in: null, fade_out: null },
  gain_db: 0,
});
const audioTrack = (trackId: string, clips: ClipDetail[] = [], automation: TrackDetail["automation"] = []): TrackDetail => ({
  track_id: trackId, kind: "audio", name: trackId, gain_db: 0, pan: 0,
  mute: false, solo: false, effects: [], plugin_health: [], automation, clips,
});

it("repaints inherited track colors while preserving explicit clip colors", async () => {
  const inherited = audioClip("inherited");
  const explicit = { ...audioClip("explicit", 48000), color: "#c48872" };
  const renderColors = async (color: string) => act(async () => root.render(<I18nProvider><Timeline
    tracks={[audioTrack("bass", [inherited, explicit])]} trackColors={{ bass: color }}
    markers={[]} sampleRate={48000} tempoBpm={120} revision={0} playheadSample={0} playing={false}
    selectedClipIds={new Set()} lastSelectedClipId={null} snapMode="off"
    onSnapModeChange={() => {}} onSelectionChange={() => {}} onApplyBatch={apply}
    onApplyInternalBatch={() => {}} onConsolidate={() => {}}
    loopEnabled={false} loopStart={0} loopEnd={0} expandedTrackIds={new Set()} parameterMetadata={[]}
  /></I18nProvider>));
  await renderColors("#91a38a");
  expect(document.querySelector<HTMLElement>('[data-clip-id="inherited"]')!.style.borderColor).toBe("rgb(145, 163, 138)");
  await renderColors("#8d9fba");
  expect(document.querySelector<HTMLElement>('[data-clip-id="inherited"]')!.style.borderColor).toBe("rgb(141, 159, 186)");
  expect(document.querySelector<HTMLElement>('[data-clip-id="explicit"]')!.style.borderColor).toBe("rgb(196, 136, 114)");
});

it("offers one batch for joining selected MIDI regions and disables audio with a reason", async () => {
  const midi = (id: string, start: number): ClipDetail => ({
    clip_id: id, placement: { type: "musical", start }, extent: { type: "musical", len: 960000 },
    content: { type: "midi", value: { notes: [], events: [], local_start: 0, local_len: 960000 } },
    fades: { fade_in: null, fade_out: null }, gain_db: 0,
  });
  const clips = [midi("one", 0), midi("two", 960000)];
  const track = { ...audioTrack("track", clips), kind: "midi" as const };
  const render = async (current: TrackDetail) => act(async () => root.render(<I18nProvider><Timeline
    tracks={[current]} markers={[]} sampleRate={48000} tempoBpm={120} revision={0} playheadSample={0} playing={false}
    selectedClipIds={new Set(current.clips.map(clip => clip.clip_id))} lastSelectedClipId={current.clips[0].clip_id} snapMode="off"
    onSnapModeChange={() => {}} onSelectionChange={() => {}} onApplyBatch={apply} onApplyInternalBatch={() => {}} onConsolidate={() => {}}
    loopEnabled={false} loopStart={0} loopEnd={0} expandedTrackIds={new Set()} parameterMetadata={[]}
  /></I18nProvider>));
  await render(track);
  container = document.querySelector<HTMLElement>(".timeline-container")!;
  await act(async () => container.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true, clientX: 10, clientY: 60 })));
  const mute = Array.from(document.querySelectorAll(".timeline-context-menu button")).find(button => button.textContent === "Mute/Unmute") as HTMLButtonElement;
  await act(async () => mute.click());
  expect(apply.mock.calls[0][0].commands).toEqual([
    { kind: "set_clip_muted", payload: { clip_id: "one", muted: true } },
    { kind: "set_clip_muted", payload: { clip_id: "two", muted: true } },
  ]);
  apply.mockClear();
  await act(async () => container.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true, clientX: 10, clientY: 60 })));
  const join = Array.from(document.querySelectorAll(".timeline-context-menu button")).find(button => button.textContent === "Join MIDI regions") as HTMLButtonElement;
  expect(join.disabled).toBe(false);
  await act(async () => join.click());
  expect(apply).toHaveBeenCalledTimes(1);
  expect(apply.mock.calls[0][0].commands.map((command: { kind: string }) => command.kind)).toEqual(["delete_clip", "delete_clip", "add_clip"]);
  await render(audioTrack("audio", [audioClip("audio1"), audioClip("audio2", 48000)]));
  await act(async () => container.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true, clientX: 10, clientY: 60 })));
  const disabled = Array.from(document.querySelectorAll(".timeline-context-menu button")).find(button => button.textContent === "Join MIDI regions") as HTMLButtonElement;
  expect(disabled.disabled).toBe(true);
  expect(disabled.title).toContain("Audio regions cannot be joined");
});

it("keeps a move region at the centre of a clip narrower than both trim handles", async () => {
  const clip = audioClip("short");
  clip.extent = { type: "samples", len: 4032 }; // Eight CSS pixels after the initial song fit.
  const internalApply = vi.fn();
  await act(async () => root.render(<I18nProvider><Timeline
    tracks={[audioTrack("track", [clip, audioClip("tail", 432000)])]} markers={[]} sampleRate={48000} tempoBpm={120}
    revision={0} playheadSample={0} playing={false} selectedClipIds={new Set()} lastSelectedClipId={null}
    snapMode="off" onSnapModeChange={() => {}} onSelectionChange={() => {}}
    onApplyBatch={apply} onApplyInternalBatch={internalApply} onConsolidate={() => {}}
    loopEnabled={false} loopStart={0} loopEnd={0} expandedTrackIds={new Set()} parameterMetadata={[]}
  /></I18nProvider>));
  container = document.querySelector<HTMLElement>(".timeline-container")!;
  await act(async () => container.dispatchEvent(new MouseEvent("pointerdown", { bubbles: true, clientX: 4, clientY: 60 })));
  await act(async () => container.dispatchEvent(new MouseEvent("pointermove", { bubbles: true, clientX: 50, clientY: 60 })));
  await act(async () => container.dispatchEvent(new MouseEvent("pointerup", { bubbles: true, clientX: 50, clientY: 60 })));
  expect(internalApply).toHaveBeenCalledTimes(1);
  expect(internalApply.mock.calls[0][0].commands[0]).toMatchObject({ kind: "move_clip", payload: { clip: "short" } });
  expect(apply).not.toHaveBeenCalled();
});

it("moves a clip to the track under the pointer across expanded automation lanes", async () => {
  const tracks = [audioTrack("top"), audioTrack("expanded", [], [{
    id: "automation", target: { instance_id: "plugin", stable_slot_id: "slot", plugin_id: { backend: "vst3", id: "vst3:test" }, param_id: "gain" },
    timebase: "musical", state: { state: "active" }, points: [],
  }]), audioTrack("source", [audioClip("clip")])];
  const internalApply = vi.fn();
  await act(async () => root.render(<I18nProvider><Timeline
    tracks={tracks} markers={[]} sampleRate={48_000} tempoBpm={120} revision={0} playheadSample={0} playing={false}
    selectedClipIds={new Set()} lastSelectedClipId={null} snapMode="off"
    onSnapModeChange={() => {}} onSelectionChange={() => {}} onApplyBatch={apply}
    onApplyInternalBatch={internalApply} onConsolidate={() => {}}
    loopEnabled={false} loopStart={0} loopEnd={0} expandedTrackIds={new Set(["expanded"])} parameterMetadata={[]}
  /></I18nProvider>));
  container = document.querySelector<HTMLElement>(".timeline-container")!;

  // The source clip is on track 2. Track 1 is taller because its automation lane is expanded.
  await act(async () => container.dispatchEvent(new MouseEvent("pointerdown", { bubbles: true, clientX: 50, clientY: 311 })));
  await act(async () => container.dispatchEvent(new MouseEvent("pointermove", { bubbles: true, clientX: 50, clientY: 144 })));
  await act(async () => container.dispatchEvent(new MouseEvent("pointerup", { bubbles: true, clientX: 50, clientY: 144 })));

  expect(internalApply).toHaveBeenCalledTimes(1);
  expect(internalApply.mock.calls[0][0].commands[0].payload).toMatchObject({ clip: "clip", track: "expanded" });
});
it("rubber-band selects clips at their visible position below expanded tracks", async () => {
  const tracks = [audioTrack("expanded", [], [{
    id: "automation", target: { instance_id: "plugin", stable_slot_id: "slot", plugin_id: { backend: "vst3", id: "vst3:test" }, param_id: "gain" },
    timebase: "musical", state: { state: "active" }, points: [],
  }]), audioTrack("middle"), audioTrack("source", [audioClip("clip", 48_000)])];
  const onSelectionChange = vi.fn();
  await act(async () => root.render(<I18nProvider><Timeline
    tracks={tracks} markers={[]} sampleRate={48_000} tempoBpm={120} revision={0} playheadSample={0} playing={false}
    selectedClipIds={new Set()} lastSelectedClipId={null} snapMode="off"
    onSnapModeChange={() => {}} onSelectionChange={onSelectionChange} onApplyBatch={apply}
    onApplyInternalBatch={() => {}} onConsolidate={() => {}}
    loopEnabled={false} loopStart={0} loopEnd={0} expandedTrackIds={new Set(["expanded"])} parameterMetadata={[]}
  /></I18nProvider>));
  container = document.querySelector<HTMLElement>(".timeline-container")!;

  // Track 2 starts at y=268. The band intersects the newly visible bottom of its clip (y=270..346).
  await act(async () => container.dispatchEvent(new MouseEvent("pointerdown", { bubbles: true, clientX: 400, clientY: 344 })));
  await act(async () => container.dispatchEvent(new MouseEvent("pointermove", { bubbles: true, clientX: 900, clientY: 345 })));
  await act(async () => container.dispatchEvent(new MouseEvent("pointerup", { bubbles: true, clientX: 900, clientY: 345 })));

  expect(onSelectionChange).toHaveBeenLastCalledWith(new Set(["clip"]), "clip");
});
it.each([[100, 400], [400, 100]])("commits the release coordinate without waiting for move state (%s to %s)", async (start, end) => {
  await act(async () => { pointer("pointerdown", start, true); });
  await act(async () => { pointer("pointermove", 200, true); pointer("pointerup", end, true); });
  const first = apply.mock.calls[0][0].commands[0].payload;
  apply.mockClear();
  await act(async () => { pointer("pointerdown", start, true); });
  await act(async () => { pointer("pointermove", end, true); });
  await act(async () => { pointer("pointerup", end, true); });
  expect(apply.mock.calls[0][0].commands[0].payload).toEqual(first);
  expect(first.enabled).toBe(true);
  expect(first.end_sample).toBeGreaterThan(first.start_sample);
});
it("does not create a loop when dragging the playhead", async () => {
  await act(async () => { pointer("pointerdown", 100); pointer("pointermove", 400); pointer("pointerup", 400); });
  expect(apply).not.toHaveBeenCalled();
  expect(invoke).toHaveBeenCalledWith("transport_control", expect.objectContaining({ action: expect.objectContaining({ action: "seek" }) }));
});
it("snaps playhead moves to the selected beat grid unless Alt is held", async () => {
  await act(async () => root.render(<I18nProvider><Timeline
    tracks={[]} markers={[]} sampleRate={48000} tempoBpm={120} revision={0} playheadSample={0} playing={false}
    selectedClipIds={new Set()} lastSelectedClipId={null} snapMode="beat"
    onSnapModeChange={() => {}} onSelectionChange={() => {}} onApplyBatch={apply}
    onApplyInternalBatch={() => {}} onConsolidate={() => {}}
    loopEnabled={false} loopStart={0} loopEnd={0} expandedTrackIds={new Set()} parameterMetadata={[]}
  /></I18nProvider>));
  await act(async () => container.dispatchEvent(new MouseEvent("pointerdown", { bubbles: true, clientX: 120, clientY: 10 })));
  expect(invoke).toHaveBeenLastCalledWith("transport_control", { action: { action: "seek", sample: 48000 } });
  await act(async () => container.dispatchEvent(new MouseEvent("pointermove", { bubbles: true, clientX: 120, clientY: 10, altKey: true })));
  expect(invoke).toHaveBeenLastCalledWith("transport_control", { action: { action: "seek", sample: 57600 } });
});
it("creates a grid-snapped loop with Shift and bypasses the grid with Alt", async () => {
  await act(async () => root.render(<I18nProvider><Timeline
    tracks={[]} markers={[]} sampleRate={48000} tempoBpm={120} revision={0} playheadSample={0} playing={false}
    selectedClipIds={new Set()} lastSelectedClipId={null} snapMode="beat"
    onSnapModeChange={() => {}} onSelectionChange={() => {}} onApplyBatch={apply}
    onApplyInternalBatch={() => {}} onConsolidate={() => {}}
    loopEnabled={false} loopStart={0} loopEnd={0} expandedTrackIds={new Set()} parameterMetadata={[]}
  /></I18nProvider>));
  await act(async () => { pointer("pointerdown", 120, true); pointer("pointerup", 270, true); });
  expect(apply.mock.calls.at(-1)![0].commands[0].payload).toEqual({ enabled: true, start_sample: 48000, end_sample: 120000 });
  await act(async () => {
    container.dispatchEvent(new MouseEvent("pointerdown", { bubbles: true, clientX: 120, clientY: 10, shiftKey: true, altKey: true }));
    container.dispatchEvent(new MouseEvent("pointerup", { bubbles: true, clientX: 270, clientY: 10, shiftKey: true, altKey: true }));
  });
  expect(apply.mock.calls.at(-1)![0].commands[0].payload).toEqual({ enabled: true, start_sample: 57600, end_sample: 129600 });
});
it("resizes the loop end on the beat grid and Alt bypasses snapping", async () => {
  await act(async () => root.render(<I18nProvider><Timeline
    tracks={[]} markers={[]} sampleRate={48000} tempoBpm={120} revision={0} playheadSample={0} playing={false}
    selectedClipIds={new Set()} lastSelectedClipId={null} snapMode="beat"
    onSnapModeChange={() => {}} onSelectionChange={() => {}} onApplyBatch={apply}
    onApplyInternalBatch={() => {}} onConsolidate={() => {}}
    loopEnabled={true} loopStart={24000} loopEnd={96000} expandedTrackIds={new Set()} parameterMetadata={[]}
  /></I18nProvider>));
  const handle = container.querySelector<HTMLElement>('[data-loop-handle="end"]');
  expect(handle).not.toBeNull();
  await act(async () => {
    handle!.dispatchEvent(new MouseEvent("pointerdown", { bubbles: true, clientX: 200, clientY: 10 }));
    pointer("pointerup", 270);
  });
  expect(apply.mock.calls.at(-1)![0].commands[0].payload).toEqual({ enabled: true, start_sample: 24000, end_sample: 120000 });
  await act(async () => {
    handle!.dispatchEvent(new MouseEvent("pointerdown", { bubbles: true, clientX: 200, clientY: 10 }));
    container.dispatchEvent(new MouseEvent("pointerup", { bubbles: true, clientX: 270, clientY: 10, altKey: true }));
  });
  expect(apply.mock.calls.at(-1)![0].commands[0].payload).toEqual({ enabled: true, start_sample: 24000, end_sample: 129600 });
});
it("does not enable a zero-length loop on a ruler click", async () => {
  await act(async () => { pointer("pointerdown", 100); pointer("pointerup", 100); });
  expect(apply).not.toHaveBeenCalled();
});
it("shows marker names without hovering", () => {
  expect(container.querySelector(".timeline-marker")?.textContent).toBe("Intro");
});
it("binds the native horizontal scrollbar to the timeline sample offset", async () => {
  const tracks = [audioTrack("track", [audioClip("first"), audioClip("later", 480_000)])];
  const timeline = React.createRef<TimelineRef>();
  await act(async () => root.render(<I18nProvider><Timeline ref={timeline}
    tracks={tracks} markers={[]} sampleRate={48_000} tempoBpm={120} revision={0} playheadSample={0} playing={false}
    selectedClipIds={new Set()} lastSelectedClipId={null} snapMode="off"
    onSnapModeChange={() => {}} onSelectionChange={() => {}} onApplyBatch={apply}
    onApplyInternalBatch={() => {}} onConsolidate={() => {}}
    loopEnabled={false} loopStart={0} loopEnd={0} expandedTrackIds={new Set()} parameterMetadata={[]}
  /></I18nProvider>));
  // Zoom moved off the toolbar to the View menu, shortcuts and gestures; all call the ref.
  await act(async () => timeline.current!.zoom(1 / 1.2));
  const scrollbar = document.querySelector<HTMLElement>(".timeline-scrollbar")!;
  expect(scrollbar.tabIndex).toBe(0);
  expect(document.querySelector(".timeline-range")).toBeNull();
  await act(async () => {
    scrollbar.scrollLeft = 20;
    scrollbar.dispatchEvent(new Event("scroll", { bubbles: true }));
  });
  expect(Number(scrollbar.getAttribute("aria-valuenow"))).toBeGreaterThan(0);
});
it("leaves an ordinary vertical wheel available to the arrangement scroller", () => {
  const event = new WheelEvent("wheel", { bubbles: true, cancelable: true, deltaY: 40 });
  container.dispatchEvent(event);
  expect(event.defaultPrevented).toBe(false);
});
it("portals a pinned marker's context menu at the viewport pointer despite arrangement scrolling", async () => {
  vi.spyOn(container, "getBoundingClientRect").mockReturnValue({ left: 100, top: -200 } as DOMRect);
  const lane = container.querySelector<HTMLElement>(".timeline-marker-lane")!;
  vi.spyOn(lane, "getBoundingClientRect").mockReturnValue({ left: 100, top: 30 } as DOMRect);
  await act(async () => container.querySelector(".timeline-marker")!.dispatchEvent(new MouseEvent("pointerdown", {
    bubbles: true, button: 2, clientX: 120, clientY: 66,
  })));
  const menu = document.querySelector<HTMLElement>(".timeline-context-menu")!;
  expect(menu.parentElement).toBe(document.body);
  expect(menu.style.left).toBe("120px");
  expect(menu.style.top).toBe("66px");
});
it("cancels native wheel defaults without a passive React listener", async () => {
  const event = new WheelEvent("wheel", { bubbles: true, cancelable: true, ctrlKey: true, deltaY: -10 });
  await act(async () => container.dispatchEvent(event));
  expect(event.defaultPrevented).toBe(true);
});

it("moves and deletes a point in a 775-point native fader lane with one bounded command each", async () => {
  const points: TrackDetail["automation"][number]["points"] = Array.from({ length: 775 }, (_, i) => ({
    at: { type: "absolute", start: i * 48000 }, value: -16, curve: { curve: "hold" },
  }));
  const tracks = [audioTrack("native", [], [{ id: "native-fader", target: { kind: "track_fader", track: "native" },
    timebase: "absolute_sample", state: { state: "active" }, points }])];
  await act(async () => root.render(<I18nProvider><Timeline
    tracks={tracks} markers={[]} sampleRate={48000} tempoBpm={120} revision={0} playheadSample={0} playing={false}
    selectedClipIds={new Set()} lastSelectedClipId={null} snapMode="off"
    onSnapModeChange={() => {}} onSelectionChange={() => {}} onApplyBatch={apply}
    onApplyInternalBatch={() => {}} onConsolidate={() => {}}
    loopEnabled={false} loopStart={0} loopEnd={0} expandedTrackIds={new Set(["native"])} parameterMetadata={[]}
  /></I18nProvider>));
  const svg = document.querySelector<SVGSVGElement>(".automation-lane svg")!;
  const circle = svg.querySelector("circle")!;
  vi.mocked(invoke).mockClear();
  // Move and up are batched; the final up coordinate still determines the edit.
  await act(async () => {
    circle.dispatchEvent(new MouseEvent("pointerdown", { bubbles: true, clientX: 0, clientY: 20 }));
    svg.dispatchEvent(new MouseEvent("pointermove", { bubbles: true, clientX: 50, clientY: 30 }));
    await new Promise((resolve) => setTimeout(resolve, 30));
    expect(invoke).toHaveBeenCalledWith("preview_automation_value", expect.objectContaining({ target: expect.objectContaining({ kind: "track_fader" }), end: false }));
    svg.dispatchEvent(new MouseEvent("pointerup", { bubbles: true, clientX: 100, clientY: 40 }));
  });
  const moved = apply.mock.calls[0][0].commands;
  expect(moved).toHaveLength(1);
  expect(moved[0]).toMatchObject({ kind: "update_automation_point", payload: {
    target: "track:native:fader", point_index: 0, expected: points[0], value: -38,
  } });
  expect(moved[0].payload.at.start).toBeGreaterThan(0);
  apply.mockClear();
  await act(async () => circle.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true })));
  const pointMenu = document.querySelector<HTMLElement>('[role="menu"]');
  expect(pointMenu).not.toBeNull();
  expect(pointMenu?.parentElement).toBe(document.body);
  expect(pointMenu?.style.position).toBe("fixed");
  const curveSelect = document.querySelector<HTMLSelectElement>('[role="menu"] select')!;
  await act(async () => {
    curveSelect.value = "bezier";
    curveSelect.dispatchEvent(new Event("change", { bubbles: true }));
  });
  await act(async () => [...document.querySelectorAll("button")].find((button) => button.textContent === "Apply curve")?.click());
  expect(apply.mock.calls[0][0].commands).toEqual([{ kind: "set_automation_curve", payload: {
    target: "track:native:fader", point_index: 0, expected: points[0], curve: { curve: "bezier", tension: 0 },
  } }]);
  apply.mockClear();
  await act(async () => circle.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true })));
  await act(async () => [...document.querySelectorAll("button")].find((button) => button.textContent === "Delete point")?.click());
  expect(apply.mock.calls[0][0].commands).toEqual([{ kind: "delete_automation_point", payload: {
    target: "track:native:fader", point_index: 0, expected: points[0],
  } }]);
  apply.mockClear();
  await act(async () => {
    circle.dispatchEvent(new MouseEvent("pointerdown", { bubbles: true, clientX: 0, clientY: 20 }));
    svg.dispatchEvent(new MouseEvent("pointermove", { bubbles: true, clientX: 50, clientY: 30 }));
    svg.dispatchEvent(new MouseEvent("pointercancel", { bubbles: true }));
    svg.dispatchEvent(new MouseEvent("pointerup", { bubbles: true, clientX: 100, clientY: 40 }));
  });
  expect(apply).not.toHaveBeenCalled();
  await act(async () => {
    circle.dispatchEvent(new MouseEvent("pointerdown", { bubbles: true, clientX: 0, clientY: 20 }));
    svg.dispatchEvent(new MouseEvent("lostpointercapture", { bubbles: true }));
    svg.dispatchEvent(new MouseEvent("pointerup", { bubbles: true, clientX: 100, clientY: 40 }));
  });
  expect(apply).not.toHaveBeenCalled();
});

it("commits a released automation point after the lane is collapsed during preview flush", async () => {
  const point: TrackDetail["automation"][number]["points"][number] = {
    at: { type: "absolute", start: 0 }, value: -16, curve: { curve: "hold" },
  };
  const tracks = [audioTrack("native", [], [{
    id: "native-fader", target: { kind: "track_fader", track: "native" },
    timebase: "absolute_sample", state: { state: "active" }, points: [point],
  }])];
  const previewGate: { release: (() => void) | null } = { release: null };
  const previewCalls: Array<{ command: string; args: unknown }> = [];
  vi.mocked(invoke).mockImplementation(async (command, args) => {
    previewCalls.push({ command, args });
    if (command === "preview_automation_value" && (args as { end?: boolean }).end === false) {
      await new Promise<void>((resolve) => { previewGate.release = resolve; });
    }
    return null;
  });
  const renderTimeline = (expanded: boolean) => root.render(<I18nProvider><Timeline
    tracks={tracks} markers={[]} sampleRate={48_000} tempoBpm={120} revision={0} playheadSample={0} playing={false}
    selectedClipIds={new Set()} lastSelectedClipId={null} snapMode="off"
    onSnapModeChange={() => {}} onSelectionChange={() => {}} onApplyBatch={apply}
    onApplyInternalBatch={() => {}} onConsolidate={() => {}}
    loopEnabled={false} loopStart={0} loopEnd={0} expandedTrackIds={expanded ? new Set(["native"]) : new Set()} parameterMetadata={[]}
  /></I18nProvider>);
  await act(async () => renderTimeline(true));
  const svg = document.querySelector<SVGSVGElement>(".automation-lane svg")!;
  const pointNode = svg.querySelector("circle")!;
  await act(async () => {
    pointNode.dispatchEvent(new MouseEvent("pointerdown", { bubbles: true, clientX: 0, clientY: 20 }));
    svg.dispatchEvent(new MouseEvent("pointermove", { bubbles: true, clientX: 50, clientY: 30 }));
    await new Promise((resolve) => setTimeout(resolve, 30));
  });
  expect(invoke).toHaveBeenCalledWith("preview_automation_value", expect.objectContaining({ end: false }));

  await act(async () => {
    svg.dispatchEvent(new MouseEvent("pointerup", { bubbles: true, clientX: 100, clientY: 40 }));
    svg.dispatchEvent(new MouseEvent("pointerup", { bubbles: true, clientX: 100, clientY: 40 }));
    renderTimeline(false);
  });
  expect(apply).not.toHaveBeenCalled();
  previewGate.release?.();
  await act(async () => { await new Promise((resolve) => setTimeout(resolve, 0)); });

  expect(previewCalls.filter(({ command, args }) => command === "preview_automation_value" && (args as { end?: boolean }).end === true)).toHaveLength(1);
  expect(apply).toHaveBeenCalledTimes(1);
  expect(apply.mock.calls[0][0].commands[0]).toMatchObject({ kind: "update_automation_point", payload: { target: "track:native:fader" } });
});

it("does not end an automation preview when the lane unmounts without a gesture", async () => {
  const track = audioTrack("preview-cleanup", [], [{ id: "cleanup-fader", target: { kind: "track_fader", track: "preview-cleanup" },
    timebase: "absolute_sample", state: { state: "active" }, points: [{ at: { type: "absolute", start: 0 }, value: -16 }] }]);
  await act(async () => root.render(<I18nProvider><Timeline
    tracks={[track]} markers={[]} sampleRate={48000} tempoBpm={120} revision={0} playheadSample={0} playing={false}
    selectedClipIds={new Set()} lastSelectedClipId={null} snapMode="off" onSnapModeChange={() => {}}
    onSelectionChange={() => {}} onApplyBatch={apply} onApplyInternalBatch={() => {}} onConsolidate={() => {}}
    loopEnabled={false} loopStart={0} loopEnd={0} expandedTrackIds={new Set(["preview-cleanup"])} parameterMetadata={[]}
  /></I18nProvider>));
  vi.mocked(invoke).mockClear();
  await act(async () => root.unmount());
  await act(async () => { await Promise.resolve(); });
  expect(invoke).not.toHaveBeenCalledWith("preview_automation_value", expect.objectContaining({ end: true }));
  const host = document.createElement("div"); document.body.append(host);
  root = createRoot(host);
  await act(async () => root.render(<I18nProvider><Timeline
    tracks={[]} markers={[]} sampleRate={48000} tempoBpm={120} revision={0} playheadSample={0} playing={false}
    selectedClipIds={new Set()} lastSelectedClipId={null} snapMode="off" onSnapModeChange={() => {}}
    onSelectionChange={() => {}} onApplyBatch={apply} onApplyInternalBatch={() => {}} onConsolidate={() => {}}
    loopEnabled={false} loopStart={0} loopEnd={0} expandedTrackIds={new Set()} parameterMetadata={[]}
  /></I18nProvider>));
  container = host.querySelector<HTMLElement>(".timeline-container")!;
});

it("ends an active automation preview before disposing the lane on unmount", async () => {
  const track = audioTrack("preview-active", [], [{ id: "active-fader", target: { kind: "track_fader", track: "preview-active" },
    timebase: "absolute_sample", state: { state: "active" }, points: [{ at: { type: "absolute", start: 0 }, value: -16 }] }]);
  await act(async () => root.render(<I18nProvider><Timeline
    tracks={[track]} markers={[]} sampleRate={48000} tempoBpm={120} revision={0} playheadSample={0} playing={false}
    selectedClipIds={new Set()} lastSelectedClipId={null} snapMode="off" onSnapModeChange={() => {}}
    onSelectionChange={() => {}} onApplyBatch={apply} onApplyInternalBatch={() => {}} onConsolidate={() => {}}
    loopEnabled={false} loopStart={0} loopEnd={0} expandedTrackIds={new Set(["preview-active"])} parameterMetadata={[]}
  /></I18nProvider>));
  const svg = document.querySelector<SVGSVGElement>(".automation-lane svg")!;
  const point = svg.querySelector("circle")!;
  vi.mocked(invoke).mockClear();
  await act(async () => {
    point.dispatchEvent(new MouseEvent("pointerdown", { bubbles: true, clientX: 0, clientY: 20 }));
    svg.dispatchEvent(new MouseEvent("pointermove", { bubbles: true, clientX: 50, clientY: 30 }));
    await new Promise((resolve) => setTimeout(resolve, 30));
  });
  expect(invoke).toHaveBeenCalledWith("preview_automation_value", expect.objectContaining({ end: false }));
  await act(async () => root.unmount());
  await act(async () => { await new Promise((resolve) => setTimeout(resolve, 0)); });
  const previewCalls = vi.mocked(invoke).mock.calls.filter(([command]) => command === "preview_automation_value");
  expect(previewCalls.at(-1)?.[1]).toMatchObject({ end: true });
  expect(previewCalls.findIndex(([, args]) => (args as { end?: boolean }).end === false))
    .toBeLessThan(previewCalls.findIndex(([, args]) => (args as { end?: boolean }).end === true));
  const host = document.createElement("div"); document.body.append(host);
  root = createRoot(host);
  await act(async () => root.render(<I18nProvider><Timeline
    tracks={[]} markers={[]} sampleRate={48000} tempoBpm={120} revision={0} playheadSample={0} playing={false}
    selectedClipIds={new Set()} lastSelectedClipId={null} snapMode="off" onSnapModeChange={() => {}}
    onSelectionChange={() => {}} onApplyBatch={apply} onApplyInternalBatch={() => {}} onConsolidate={() => {}}
    loopEnabled={false} loopStart={0} loopEnd={0} expandedTrackIds={new Set()} parameterMetadata={[]}
  /></I18nProvider>));
  container = host.querySelector<HTMLElement>(".timeline-container")!;
});

it("refuses to apply a curve from a context menu after its point changes", async () => {
  const original = { at: { type: "absolute" as const, start: 48_000 }, value: 0.25, curve: { curve: "linear" as const } };
  const makeLane = (point: typeof original): TrackDetail["automation"][number] => ({
    id: "lane", target: { kind: "track_fader", track: "native" }, timebase: "absolute_sample",
    state: { state: "active" }, points: [point],
  });
  const render = (point: typeof original) => root.render(<I18nProvider><Timeline
    tracks={[audioTrack("native", [], [makeLane(point)])]} markers={[]} sampleRate={48_000} tempoBpm={120}
    revision={0} playheadSample={0} playing={false} selectedClipIds={new Set()} lastSelectedClipId={null}
    snapMode="off" onSnapModeChange={() => {}} onSelectionChange={() => {}} onApplyBatch={apply}
    onApplyInternalBatch={() => {}} onConsolidate={() => {}} loopEnabled={false} loopStart={0} loopEnd={0}
    expandedTrackIds={new Set(["native"])} parameterMetadata={[]}
  /></I18nProvider>);
  await act(async () => render(original));
  await act(async () => document.querySelector(".automation-lane circle")!.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true })));
  const changed = { ...original, value: 0.75 };
  await act(async () => render(changed));
  await act(async () => [...document.querySelectorAll("button")].find(button => button.textContent === "Apply curve")?.click());
  expect(apply).not.toHaveBeenCalled();
});

it("ends and clears an active automation drag when its target changes", async () => {
  const expected = { at: { type: "absolute" as const, start: 48_000 }, value: 0.25, curve: { curve: "hold" as const } };
  const originalLane: TrackDetail["automation"][number] = {
    id: "lane", target: { instance_id: "original-instance", stable_slot_id: "slot", plugin_id: { backend: "vst3", id: "vst3:original" }, param_id: "gain" },
    timebase: "absolute_sample", state: { state: "active" }, points: [expected],
  };
  const replacementLane: TrackDetail["automation"][number] = {
    ...originalLane,
    target: { instance_id: "replacement-instance", stable_slot_id: "slot", plugin_id: { backend: "vst3", id: "vst3:replacement" }, param_id: "mix" },
    points: [{ at: { type: "absolute", start: 96_000 }, value: 0.75, curve: { curve: "linear" } }],
  };
  const renderLane = (lane: TrackDetail["automation"][number]) => root.render(<I18nProvider><Timeline
    tracks={[audioTrack("native", [], [lane])]} markers={[]} sampleRate={48_000} tempoBpm={120} revision={0}
    playheadSample={0} playing={false} selectedClipIds={new Set()} lastSelectedClipId={null} snapMode="off"
    onSnapModeChange={() => {}} onSelectionChange={() => {}} onApplyBatch={apply}
    onApplyInternalBatch={() => {}} onConsolidate={() => {}} loopEnabled={false}
    loopStart={0} loopEnd={0} expandedTrackIds={new Set(["native"])} parameterMetadata={[]}
  /></I18nProvider>);
  await act(async () => renderLane(originalLane));
  container = document.querySelector<HTMLElement>(".timeline-container")!;
  const initialSvg = container.querySelector<SVGSVGElement>(".automation-lane svg")!;
  const circle = initialSvg.querySelector("circle")!;
  vi.mocked(invoke).mockClear();
  await act(async () => {
    circle.dispatchEvent(new MouseEvent("pointerdown", { bubbles: true, clientX: 0, clientY: 20 }));
    initialSvg.dispatchEvent(new MouseEvent("pointermove", { bubbles: true, clientX: 50, clientY: 30 }));
    await new Promise((resolve) => setTimeout(resolve, 30));
  });
  await act(async () => renderLane(replacementLane));
  const updatedSvg = container.querySelector<SVGSVGElement>(".automation-lane svg")!;
  await act(async () => {
    updatedSvg.dispatchEvent(new MouseEvent("pointermove", { bubbles: true, clientX: 50, clientY: 30 }));
    updatedSvg.dispatchEvent(new MouseEvent("pointerup", { bubbles: true, clientX: 100, clientY: 40 }));
    await new Promise((resolve) => setTimeout(resolve, 0));
  });

  expect(apply).not.toHaveBeenCalled();
  const previewCalls = vi.mocked(invoke).mock.calls
    .filter(([command]) => command === "preview_automation_value")
    .map(([, args]) => args as { target: { instance_id: string }; end: boolean });
  expect(previewCalls.some((call) => call.target.instance_id === "original-instance" && call.end)).toBe(true);
  expect(previewCalls.some((call) => call.target.instance_id === "replacement-instance")).toBe(false);
});

it("does not start an automation drag on secondary click before deleting the point", async () => {
  const expected = { at: { type: "absolute" as const, start: 48_000 }, value: 0.25, curve: { curve: "linear" as const } };
  const lane: TrackDetail["automation"][number] = {
    id: "lane",
    target: { instance_id: "instance", stable_slot_id: "slot", plugin_id: { backend: "vst3", id: "vst3:test" }, param_id: "gain" },
    timebase: "absolute_sample", state: { state: "active" }, points: [expected],
  };
  await act(async () => root.render(<I18nProvider><Timeline
    tracks={[audioTrack("native", [], [lane])]} markers={[]} sampleRate={48_000} tempoBpm={120} revision={0}
    playheadSample={0} playing={false} selectedClipIds={new Set()} lastSelectedClipId={null} snapMode="off"
    onSnapModeChange={() => {}} onSelectionChange={() => {}} onApplyBatch={apply}
    onApplyInternalBatch={() => {}} onConsolidate={() => {}} loopEnabled={false}
    loopStart={0} loopEnd={0} expandedTrackIds={new Set(["native"])} parameterMetadata={[]}
  /></I18nProvider>));
  const svg = document.querySelector<SVGSVGElement>(".automation-lane svg")!;
  const circle = svg.querySelector("circle")!;
  const capture = vi.mocked(SVGElement.prototype.setPointerCapture);
  await act(async () => {
    circle.dispatchEvent(new MouseEvent("pointerdown", { bubbles: true, button: 2, clientX: 0, clientY: 20 }));
    svg.dispatchEvent(new MouseEvent("pointerup", { bubbles: true, button: 2, clientX: 100, clientY: 40 }));
    circle.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true }));
  });

  expect(capture).not.toHaveBeenCalled();
  expect(apply).not.toHaveBeenCalled();
  expect(document.querySelector('[role="menu"]')).not.toBeNull();
  await act(async () => [...document.querySelectorAll("button")].find((button) => button.textContent === "Delete point")?.click());
  expect(apply.mock.calls[0][0].commands).toEqual([{
    kind: "delete_automation_point",
    payload: { target: "instance:gain", point_index: 0, expected },
  }]);
});

it("draws outgoing Hold and Bezier automation curves with the engine's clamped easing", async () => {
  const points: TrackDetail["automation"][number]["points"] = [
    { at: { type: "absolute", start: 0 }, value: 0.25, curve: { curve: "hold" } },
    { at: { type: "absolute", start: 48_000 }, value: 0.75, curve: { curve: "bezier", tension: 1.5 } },
    { at: { type: "absolute", start: 96_000 }, value: 0.5, curve: { curve: "bezier", tension: -1.5 } },
    { at: { type: "absolute", start: 144_000 }, value: 0.25 },
  ];
  const lane: TrackDetail["automation"][number] = {
    id: "curve-lane",
    target: { instance_id: "curve-instance", stable_slot_id: "slot", plugin_id: { backend: "vst3", id: "vst3:curve" }, param_id: "value" },
    timebase: "absolute_sample", state: { state: "active" }, points,
  };
  await act(async () => root.render(<I18nProvider><Timeline
    tracks={[audioTrack("curves", [], [lane])]} markers={[]} sampleRate={48_000} tempoBpm={120} revision={0}
    playheadSample={0} playing={false} selectedClipIds={new Set()} lastSelectedClipId={null} snapMode="off"
    onSnapModeChange={() => {}} onSelectionChange={() => {}} onApplyBatch={apply}
    onApplyInternalBatch={() => {}} onConsolidate={() => {}} loopEnabled={false}
    loopStart={0} loopEnd={0} expandedTrackIds={new Set(["curves"])} parameterMetadata={[]}
  /></I18nProvider>));
  const svg = document.querySelector<SVGSVGElement>(".automation-lane svg")!;
  const coords = [...svg.querySelectorAll("circle")].map((circle) => ({
    x: Number(circle.getAttribute("cx")),
    y: Number(circle.getAttribute("cy")),
  }));
  const path = svg.querySelector("path")?.getAttribute("d") ?? "";
  const holdLeft = coords[0];
  const holdRight = coords[1];
  const easeInLeft = coords[1];
  const easeInRight = coords[2];
  const easeOutLeft = coords[2];
  const easeOutRight = coords[3];

  expect(path).toContain(`L ${holdRight.x} ${holdLeft.y} L ${holdRight.x} ${holdRight.y}`);
  expect(path).toContain(`C ${easeInLeft.x + (easeInRight.x - easeInLeft.x) / 3} ${easeInLeft.y} ${easeInLeft.x + (easeInRight.x - easeInLeft.x) * 2 / 3} ${easeInLeft.y} ${easeInRight.x} ${easeInRight.y}`);
  expect(path).toContain(`C ${easeOutLeft.x + (easeOutRight.x - easeOutLeft.x) / 3} ${easeOutLeft.y + easeOutRight.y - easeOutLeft.y} ${easeOutLeft.x + (easeOutRight.x - easeOutLeft.x) * 2 / 3} ${easeOutLeft.y + easeOutRight.y - easeOutLeft.y} ${easeOutRight.x} ${easeOutRight.y}`);
  const scrollbar = document.querySelector<HTMLElement>(".timeline-scrollbar")!;
  await act(async () => {
    scrollbar.scrollLeft = 400;
    scrollbar.dispatchEvent(new Event("scroll", { bubbles: true }));
  });
  const scrolledPath = svg.querySelector("path")?.getAttribute("d") ?? "";
  expect(scrolledPath).not.toMatch(/(?:M|L|C)\s+-/);
});

it("connects the clipped SVG path to a first point that starts inside the viewport", async () => {
  const points: TrackDetail["automation"][number]["points"] = [
    { at: { type: "absolute", start: 48_000 }, value: 0.25, curve: { curve: "bezier", tension: 0.5 } },
    { at: { type: "absolute", start: 96_000 }, value: 0.75 },
  ];
  const lane: TrackDetail["automation"][number] = {
    id: "leading-bezier", target: { kind: "track_fader", track: "native" },
    timebase: "absolute_sample", state: { state: "active" }, points,
  };
  await act(async () => root.render(<I18nProvider><Timeline
    tracks={[audioTrack("native", [], [lane])]} markers={[]} sampleRate={48_000} tempoBpm={120} revision={0}
    playheadSample={0} playing={false} selectedClipIds={new Set()} lastSelectedClipId={null} snapMode="off"
    onSnapModeChange={() => {}} onSelectionChange={() => {}} onApplyBatch={apply}
    onApplyInternalBatch={() => {}} onConsolidate={() => {}} loopEnabled={false} loopStart={0} loopEnd={0}
    expandedTrackIds={new Set(["native"])} parameterMetadata={[]}
  /></I18nProvider>));
  const svg = document.querySelector<SVGSVGElement>(".automation-lane svg")!;
  const first = svg.querySelector("circle")!;
  const x = Number(first.getAttribute("cx"));
  const y = Number(first.getAttribute("cy"));
  const path = svg.querySelector("path")?.getAttribute("d") ?? "";
  expect(x).toBeGreaterThan(0);
  expect(path).toContain(`M 0 ${y} L ${x} ${y} C`);
});

it("extends a held automation value across the viewport when every point is to its right", async () => {
  const lane: TrackDetail["automation"][number] = {
    id: "future-points", target: { kind: "track_fader", track: "native" },
    timebase: "absolute_sample", state: { state: "active" },
    points: [
      { at: { type: "absolute", start: 10_000_000 }, value: -12, curve: { curve: "hold" } },
      { at: { type: "absolute", start: 20_000_000 }, value: -24 },
    ],
  };
  await act(async () => root.render(<I18nProvider><Timeline
    tracks={[audioTrack("native", [], [lane])]} markers={[]} sampleRate={48_000} tempoBpm={120} revision={0}
    playheadSample={0} playing={false} selectedClipIds={new Set()} lastSelectedClipId={null} snapMode="off"
    onSnapModeChange={() => {}} onSelectionChange={() => {}} onApplyBatch={apply}
    onApplyInternalBatch={() => {}} onConsolidate={() => {}} loopEnabled={false} loopStart={0} loopEnd={0}
    expandedTrackIds={new Set(["native"])} parameterMetadata={[]}
  /></I18nProvider>));
  const svg = document.querySelector<SVGSVGElement>(".automation-lane svg")!;
  const first = svg.querySelector("circle")!;
  const y = Number(first.getAttribute("cy"));
  const path = svg.querySelector("path")?.getAttribute("d") ?? "";
  expect(path).toMatch(new RegExp(`^M 0 ${y} L [1-9][0-9.]* ${y}$`));
});

it("does not let timeline capture a pointer starting on automation background", async () => {
  const lane: TrackDetail["automation"][number] = { id: "lane", target: { kind: "track_fader", track: "native" }, timebase: "musical", state: { state: "active" }, points: [] };
  await act(async () => root.render(<I18nProvider><Timeline
    tracks={[audioTrack("native", [], [lane])]} markers={[]} sampleRate={48000} tempoBpm={120} revision={0} playheadSample={0} playing={false}
    selectedClipIds={new Set()} lastSelectedClipId={null} snapMode="off"
    onSnapModeChange={() => {}} onSelectionChange={() => {}} onApplyBatch={apply}
    onApplyInternalBatch={() => {}} onConsolidate={() => {}}
    loopEnabled={false} loopStart={0} loopEnd={0} expandedTrackIds={new Set(["native"])} parameterMetadata={[]}
  /></I18nProvider>));
  vi.mocked(HTMLElement.prototype.setPointerCapture).mockClear();
  const svg = document.querySelector<SVGSVGElement>(".automation-lane svg")!;
  await act(async () => svg.dispatchEvent(new MouseEvent("pointerdown", { bubbles: true, clientX: 300, clientY: 150 })));
  expect(HTMLElement.prototype.setPointerCapture).not.toHaveBeenCalled();
});

it("uses resized lane geometry and deletes a focused point with its identity fence", async () => {
  const point = { at: { type: "absolute" as const, start: 0 }, value: -12 };
  const lane: TrackDetail["automation"][number] = { id: "resized", target: { kind: "track_fader", track: "native" }, timebase: "absolute_sample", state: { state: "active" }, points: [point] };
  await act(async () => root.render(<I18nProvider><Timeline
    tracks={[audioTrack("native", [], [lane])]} markers={[]} sampleRate={48000} tempoBpm={120} revision={0} playheadSample={0} playing={false}
    selectedClipIds={new Set()} lastSelectedClipId={null} snapMode="off" onSnapModeChange={() => {}} onSelectionChange={() => {}}
    onApplyBatch={apply} onApplyInternalBatch={() => {}} onConsolidate={() => {}} loopEnabled={false} loopStart={0} loopEnd={0}
    expandedTrackIds={new Set(["native"])} automationLaneHeights={{ resized: 120 }} parameterMetadata={[]}
  /></I18nProvider>));
  const laneElement = document.querySelector<HTMLElement>(".automation-lane")!;
  expect(laneElement.style.height).toBe("120px");
  const circle = laneElement.querySelector("circle")!;
  await act(async () => { circle.dispatchEvent(new FocusEvent("focusin", { bubbles: true })); });
  expect(laneElement.querySelector("text")?.textContent).toBe("-12.000");
  await act(async () => { circle.dispatchEvent(new KeyboardEvent("keydown", { key: "Delete", bubbles: true })); });
  expect(apply.mock.calls[0][0].commands).toEqual([{ kind: "delete_automation_point", payload: { target: "track:native:fader", point_index: 0, expected: point } }]);
});
