// @vitest-environment jsdom
import React, { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import Timeline, { type TimelineRef } from "./Timeline";
import { edgeEdit, repeatBoundaries, repeatPasses, repeatPreview } from "./timelineClipEdge";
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

it.each(["metaKey", "ctrlKey"] as const)("selects all project regions with %s+A only on the region surface", async modifier => {
  const select = vi.fn();
  const ref = React.createRef<TimelineRef>();
  const visible = [audioTrack("first", [audioClip("near"), audioClip("offscreen", 100_000_000)]),
    audioTrack("second", [audioClip("second")])];
  const projectTracks = [...visible, audioTrack("collapsed", [audioClip("hidden")])];
  const ids = new Set(["near", "offscreen", "second", "hidden"]);
  const render = (selectedClipIds = new Set<string>()) => act(async () => root.render(<I18nProvider><Timeline
    ref={ref} tracks={visible} projectTracks={projectTracks} markers={[]} sampleRate={48000} tempoBpm={120}
    revision={0} playheadSample={0} playing={false} selectedClipIds={selectedClipIds} lastSelectedClipId="near"
    snapMode="off" onSnapModeChange={() => {}} onSelectionChange={select} onApplyBatch={apply}
    onApplyInternalBatch={() => {}} onConsolidate={() => {}} loopEnabled={false} loopStart={0} loopEnd={0}
    expandedTrackIds={new Set()} parameterMetadata={[]} renderTempoLane={() => <input aria-label="Tempo" />}
  /></I18nProvider>));
  await render();
  container.focus();
  const press = (target: EventTarget, extra: KeyboardEventInit = {}) => act(async () => {
    target.dispatchEvent(new KeyboardEvent("keydown", { key: "a", [modifier]: true, bubbles: true, cancelable: true, ...extra }));
  });
  await press(document.querySelector('input[aria-label="Tempo"]')!);
  await press(document.querySelector(".timeline-snap select")!);
  await press(container, { isComposing: true });
  await press(container, { shiftKey: true });
  expect(select).not.toHaveBeenCalled();
  await press(container);
  expect(select).toHaveBeenCalledExactlyOnceWith(ids, "near");
  expect(apply).not.toHaveBeenCalled();
  await render(ids);
  await act(async () => ref.current!.remove());
  expect(apply).toHaveBeenCalledTimes(1);
  expect(apply.mock.calls[0][0].commands).toEqual([...ids].map(clip => ({ kind: "delete_clip", payload: { clip } })));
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

it("projects only the visible MIDI window and clips its last repetition without changing the source", () => {
  const vp = { startSample: 0, endSample: 144000, widthPx: 300, heightPx: 200,
    laneHeightPx: 80, trackCount: 1, dpr: 1, sampleRate: 48000, tempoBpm: 120 };
  const source = audioClip("source");
  source.extent = { type: "musical", len: 1920000 };
  source.content = { type: "midi", value: { local_start: 480000, local_len: 1920000,
    notes: [{ start: 480000, len: 960000, key: 60, velocity: 100 }] } };
  const edit = edgeEdit(source, "loop-end", 60000, x => x, vp)!;
  const clip = repeatPreview(source, edit.preview, vp);
  const boundaries = repeatBoundaries(clip, vp);
  expect(boundaries).toEqual([48000, 96000]);
  expect(clip.content.type === "midi" && clip.content.value.notes.map(n => [n.start, n.len]))
    .toEqual([[480000, 960000], [2400000, 960000], [4320000, 480000]]);
  expect(source.content.value.notes).toHaveLength(1);
  expect(edgeEdit(source, "loop-end", 10, () => 48000, vp)).toBeNull();
});

async function edgeFixture(midi = false, window?: ClipDetail["region_window"]) {
  const clip = audioClip("edge", 48000);
  clip.region_window = window;
  if (midi) {
    clip.extent = { type: "musical", len: 1920000 };
    clip.content = { type: "midi", value: { local_start: 0, local_len: 1920000,
      notes: [{ start: 0, len: 960000, key: 60, velocity: 100 }] } };
  }
  await act(async () => root.render(<I18nProvider><Timeline
    tracks={[audioTrack("track", [clip, audioClip("tail", 432000)])]} markers={[]} sampleRate={48000} tempoBpm={120}
    revision={0} playheadSample={0} playing={false} selectedClipIds={new Set()} lastSelectedClipId={null}
    snapMode="off" onSnapModeChange={() => {}} onSelectionChange={() => {}}
    onApplyBatch={apply} onApplyInternalBatch={() => {}} onConsolidate={() => {}}
    loopEnabled={false} loopStart={0} loopEnd={0} expandedTrackIds={new Set()} parameterMetadata={[]}
  /></I18nProvider>));
  const region = document.querySelector<HTMLElement>('[data-clip-id="edge"]')!;
  const left = parseFloat(region.style.left), width = parseFloat(region.style.width);
  const pointer = async (type: string, x: number, y: number) => {
    await act(async () => container.dispatchEvent(new MouseEvent(type, { bubbles: true, clientX: x, clientY: y })));
  };
  return { pointer, region, left, width, right: left + width - 2, upperY: clipY(region, 0.25), lowerY: clipY(region, 0.75) };
}

function clipY(clip: HTMLElement, fraction: number) {
  return Math.round(parseFloat(clip.style.top) + parseFloat(clip.style.height) * fraction);
}

it("shows the saved phase on remount, left trim and cancel", async () => {
  const { region, width, left, pointer } = await edgeFixture(true, {
    period: 960000, offset: 240000, extend_left: null, max_length: null,
  });
  const lines = () => Array.from(region.querySelectorAll<HTMLElement>(".timeline-repeat-boundary"),
    line => Math.round((parseFloat(line.style.left) + 1) / width * 1000));
  expect(lines()).toEqual([375, 875]);
  await pointer("pointerdown", left + 1, 60);
  await pointer("pointermove", left + 1 + width / 4, 60);
  expect(lines()).toEqual([125, 625]);
  await pointer("pointercancel", left, 60);
  expect(lines()).toEqual([375, 875]);
});

it("reuses one complete MIDI pass, not the already projected repetitions", () => {
  const vp = { startSample: 0, endSample: 144000, widthPx: 300, heightPx: 200,
    laneHeightPx: 80, trackCount: 1, dpr: 1, sampleRate: 48000, tempoBpm: 120 };
  const source = audioClip("source");
  source.extent = { type: "musical", len: 1920000 };
  source.region_window = { period: 960000, offset: 240000, extend_left: null, max_length: null };
  source.content = { type: "midi", value: { local_start: 0, local_len: 1920000,
    notes: [[0, 240000], [720000, 480000], [1680000, 240000]].map(([start, len]) => ({ start, len, key: 60, velocity: 90 })) } };
  const edit = edgeEdit(source, "loop-end", 30000, x => x, vp)!;
  const clip = repeatPreview(source, edit.preview, vp);
  const boundaries = repeatBoundaries(clip, vp);
  expect(boundaries).toEqual([18000, 42000, 66000]);
  expect(clip.content.type === "midi" && clip.content.value.notes.map(n => [n.start, n.len]))
    .toEqual([[0, 240000], [720000, 480000], [1680000, 480000], [2640000, 480000]]);
});

it("keeps a full audio pass and its phase through normal resizing, repeat and scroll", () => {
  const vp = { startSample: 0, endSample: 144000, widthPx: 300, heightPx: 200,
    laneHeightPx: 80, trackCount: 1, dpr: 1, sampleRate: 48000, tempoBpm: 120 };
  const clip = audioClip("phase", 48000);
  clip.region_window = { period: 24000, offset: 30000, extend_left: 30000, max_length: 60000 };
  if (clip.content.type !== "audio") throw new Error("audio fixture");
  clip.content.value.looped = true;
  clip.content.value.source_len = 24000;
  const left = edgeEdit(clip, "trim-start", 6000, x => x, vp)!;
  expect(left.preview.content).toEqual(clip.content);
  expect(repeatBoundaries(left.preview, vp)).toEqual([66000, 90000]);
  const right = edgeEdit(clip, "trim-end", 36000, x => x, vp)!;
  expect(right.length.value).toBe(60000);
  expect(right.preview.content).toEqual(clip.content);
  const repeat = edgeEdit(clip, "loop-end", 36000, x => x, vp)!;
  expect(repeat.length.value).toBe(84000);
  expect(repeatPasses(repeat.preview, { ...vp, startSample: 95000 })).toEqual([
    { start: 90000, end: 114000 }, { start: 114000, end: 138000 },
  ]);
  delete clip.region_window;
  expect(edgeEdit(clip, "trim-end", 36000, x => x, vp)?.length.value).toBe(84000);
});

it("projects musical period and negative offset through tempo changes without backwards repeats", () => {
  const vp = { startSample: 0, endSample: 180000, widthPx: 300, heightPx: 200,
    laneHeightPx: 80, trackCount: 1, dpr: 1, sampleRate: 48000, tempoBpm: 120,
    tempoChanges: [
      { id: "origin", start_beat: 0, start_sample: 0, bpm: 120, curve: "constant" as const },
      { id: "slow", start_beat: 1920000, start_sample: 48000, bpm: 60, curve: "constant" as const },
    ] };
  const clip = audioClip("tempo");
  clip.extent = { type: "musical", len: 4320000 };
  clip.region_window = { period: 960000, offset: -1440000, extend_left: null, max_length: null };
  expect(repeatBoundaries(clip, vp)).toEqual([36000, 72000, 120000]);
});

it("stops unedited audio at the source without issuing a no-op trim", async () => {
  const { pointer, region, right, width, lowerY } = await edgeFixture();
  await pointer("pointerdown", right, lowerY);
  await pointer("pointermove", right + width, lowerY);
  expect(parseFloat(region.style.width)).toBe(width);
  expect(region.querySelector(".timeline-source-limit")).not.toBeNull();
  await pointer("pointerup", right + width, lowerY);
  expect(apply).not.toHaveBeenCalled();
});

it.each([true, false])("clamps restored audio to the recorded source, left=%s", async start => {
  const { pointer, left, right, width, lowerY } = await edgeFixture(false,
    { period: null, offset: 12000, extend_left: 12000, max_length: 72000 });
  const x = start ? left + 1 : right;
  const to = x + (start ? -width : width);
  await pointer("pointerdown", x, lowerY);
  await pointer("pointermove", to, lowerY);
  await pointer("pointerup", to, lowerY);
  expect(apply.mock.calls[0][0].commands[0].payload.new_length.value).toBe(start ? 60000 : 72000);
});

it.each([true, false])("locks upper-right repeat across the midline, MIDI=%s", async midi => {
  const { pointer, region, right, width, upperY, lowerY } = await edgeFixture(midi);
  expect(container.querySelector(".timeline-marker-lane")?.getAttribute("title")).toContain("Shift");
  expect(container.querySelector("[data-clip-edge]")).toBeNull();
  await pointer("pointermove", right, upperY);
  expect(container.querySelectorAll('[data-clip-edge="loop-end"]')).toHaveLength(1);
  await pointer("pointerdown", right, upperY);
  await pointer("pointermove", right + width * 1.5, lowerY);
  expect(region.querySelectorAll(".timeline-repeat-boundary")).toHaveLength(2);
  await pointer("pointerup", right + width * 1.5, lowerY);
  expect(apply).toHaveBeenCalledTimes(1);
  expect(apply.mock.calls[0][0].commands).toEqual([{ kind: "trim_clip", payload: {
    clip: "edge", edge: "loop_end", new_length: {
      type: midi ? "musical" : "samples", value: midi ? 4800000 : 120000,
    },
  } }]);
  expect(region.querySelector(".timeline-repeat-boundary")).toBeNull();
});

it.each([[true, "upperY"], [true, "lowerY"], [false, "lowerY"]] as const)("trims left=%s at %s", async (start, half) => {
  const { pointer, right, left, ...vertical } = await edgeFixture(false, { period: null, offset: 0, extend_left: 0, max_length: 96000 });
  const y = vertical[half];
  const x = start ? left + 2 : right;
  await pointer("pointermove", x, y);
  expect(container.querySelector("[data-clip-edge]")?.textContent).toBe("↔");
  await pointer("pointerdown", x, y);
  await pointer("pointermove", x + 20, vertical.upperY);
  await pointer("pointerup", x + 20, vertical.upperY);
  expect(apply.mock.calls[0][0].commands[0]).toMatchObject({ kind: "trim_clip", payload: { edge: start ? "start" : "end" } });
});

it.each(["Escape", "pointercancel", "lostpointercapture"])("discards repeat on %s", async event => {
  const { pointer, right, region } = await edgeFixture();
  await pointer("pointerdown", right, 60);
  await pointer("pointermove", right + 50, 60);
  expect(region.querySelector(".timeline-repeat-boundary")).not.toBeNull();
  if (event === "Escape") await act(async () => window.dispatchEvent(new KeyboardEvent("keydown", { key: event })));
  else await pointer(event, right + 50, 60);
  expect(region.querySelector(".timeline-repeat-boundary")).toBeNull();
  await pointer("pointerup", right + 50, 60);
  expect(apply).not.toHaveBeenCalled();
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

it.each(["Alt-drag", "Copy", "Cut"])("duplicates the complete repeat on %s", async action => {
  const clip = audioClip("source");
  clip.region_window = { period: 48000, offset: 36000, extend_left: 36000, max_length: 60000 };
  const internal = vi.fn();
  const render = async (clips: ClipDetail[], revision: number) => act(async () => root.render(<I18nProvider><Timeline
    tracks={[audioTrack("track", clips), audioTrack("target")]} markers={[]} sampleRate={48000} tempoBpm={120}
    revision={revision} playheadSample={96000} playing={false} selectedClipIds={new Set(["source"])} lastSelectedClipId="source"
    snapMode="off" onSnapModeChange={() => {}} onSelectionChange={() => {}}
    onApplyBatch={apply} onApplyInternalBatch={internal} onConsolidate={() => {}}
    loopEnabled={false} loopStart={0} loopEnd={0} expandedTrackIds={new Set()} parameterMetadata={[]}
  /></I18nProvider>));
  await render([clip], 7);
  const menu = async (label: string) => {
    await act(async () => container.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, clientX: 40, clientY: 60 })));
    const button = Array.from(document.querySelectorAll<HTMLButtonElement>(".timeline-context-menu button"))
      .find(item => item.textContent === label);
    await act(async () => button!.click());
  };
  if (action === "Alt-drag") {
    for (const type of ["pointerdown", "pointermove", "pointerup"]) {
      await act(async () => container.dispatchEvent(new MouseEvent(type, {
        bubbles: true, altKey: true, clientX: 40, clientY: type === "pointerdown" ? 60 : 144,
      })));
    }
  } else {
    await menu(action);
    if (action === "Cut") expect(apply.mock.calls[0][0].commands).toEqual([{ kind: "delete_clip", payload: { clip: "source" } }]);
    await render(action === "Cut" ? [] : [audioClip("source")], 8);
    await menu("Paste");
  }
  expect(internal).toHaveBeenCalledTimes(1);
  expect(internal.mock.calls[0][0].commands).toEqual([{ kind: "duplicate_clip", payload: {
    source_clip_id: "source", new_clip_id: expect.any(String), target_track_id: action === "Alt-drag" ? "target" : "track",
    at: { type: "absolute", start: action === "Alt-drag" ? 0 : 96000 },
    ...(action === "Alt-drag" ? {} : { clipboard: { revision: 7 } }),
  } }]);
});

it("moves a clip to the track under the pointer across expanded automation lanes", async () => {
  const tracks = [audioTrack("top"), audioTrack("expanded", [audioClip("target-position")], [{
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

  const sourceY = clipY(container.querySelector<HTMLElement>('[data-clip-id="clip"]')!, 0.5);
  const targetY = clipY(container.querySelector<HTMLElement>('[data-clip-id="target-position"]')!, 0.5);
  await act(async () => container.dispatchEvent(new MouseEvent("pointerdown", { bubbles: true, clientX: 50, clientY: sourceY })));
  await act(async () => container.dispatchEvent(new MouseEvent("pointermove", { bubbles: true, clientX: 50, clientY: targetY })));
  await act(async () => container.dispatchEvent(new MouseEvent("pointerup", { bubbles: true, clientX: 50, clientY: targetY })));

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

  // The band intersects the bottom of the clip below the expanded row.
  const y = clipY(container.querySelector<HTMLElement>('[data-clip-id="clip"]')!, 1) - 2;
  await act(async () => container.dispatchEvent(new MouseEvent("pointerdown", { bubbles: true, clientX: 400, clientY: y })));
  await act(async () => container.dispatchEvent(new MouseEvent("pointermove", { bubbles: true, clientX: 900, clientY: y + 1 })));
  await act(async () => container.dispatchEvent(new MouseEvent("pointerup", { bubbles: true, clientX: 900, clientY: y + 1 })));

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
