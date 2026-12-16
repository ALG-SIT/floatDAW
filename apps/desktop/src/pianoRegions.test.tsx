// @vitest-environment jsdom
import React, { act } from "react";
import { createRoot } from "react-dom/client";
import { describe, it, expect, vi } from "vitest";
import { PianoRoll, TICKS_PER_QUARTER as Q } from "./PianoRoll";
import { I18nProvider } from "./i18n";
import { pianoRegionAtPoint, pianoRegionBounds, selectedPianoRegions } from "./pianoRegions";
import type { Batch, ClipDetail } from "./types";

function clip(id: string, start: number, local = 0): ClipDetail {
  return { clip_id: id, placement: { type: "musical", start }, extent: { type: "musical", len: 4 * Q },
    content: { type: "midi", value: { local_start: local, local_len: 4 * Q,
      notes: [{ start: local, len: Q, key: 127, velocity: 96 }], events: [] } },
    fades: { fade_in: null, fade_out: null }, gain_db: 0 };
}
const timebase = { startSample: 0, endSample: 0, widthPx: 0, heightPx: 0, laneHeightPx: 0,
  trackCount: 0, dpr: 1, sampleRate: 48_000, tempoBpm: 120, tempoChanges: [] };
async function setup() {
  const host = document.createElement("div"); document.body.append(host);
  const root = createRoot(host);
  const a = clip("a", 2 * Q, Q); const b = clip("b", 6 * Q, 3 * Q);
  const regions = [{ clip: a, trackName: "Piano", pitchBendRange: 2 }, { clip: b, trackName: "Bass", pitchBendRange: 12 }];
  const apply = vi.fn((_batch: Batch) => true);
  const audition = vi.fn();
  const render = async (sample = 0, multi = true, currentRegions = regions) => {
    await act(async () => root.render(<I18nProvider initialLanguage="en"><PianoRoll clip={a}
      regions={multi ? currentRegions : [currentRegions[0]]} busy={false} onApplyBatch={apply} onAudition={audition} playheadSample={sample}
      playing={sample > 0} sampleRate={48_000} tempoBpm={120} tempoChanges={[]}
      snapMode="off" onSnapModeChange={() => {}} /></I18nProvider>));
  };
  await render();
  const grid = () => host.querySelector<HTMLDivElement>(".grid-notes-area")!;
  const mouse = async (type: string, x: number, y = 4) => {
    await act(async () => grid().dispatchEvent(new MouseEvent(type, { bubbles: true, cancelable: true,
      button: 0, buttons: type === "mouseup" ? 0 : 1, clientX: x, clientY: y, detail: 1 })));
  };
  const cleanup = async () => { await act(async () => root.unmount()); host.remove(); };
  return { host, a, b, regions, apply, audition, render, grid, mouse, cleanup };
}

describe("multi-region piano timeline", () => {
  it("projects musical and sample clips using source offsets and tempo changes", () => {
    expect(pianoRegionBounds(clip("a", 2 * Q, Q), timebase)).toEqual({ start: 2 * Q, end: 6 * Q, sourceOffset: -Q });
    const absolute = { ...clip("b", 0), placement: { type: "absolute" as const, start: 48_000 }, extent: { type: "samples" as const, len: 48_000 } };
    expect(pianoRegionBounds(absolute, timebase)).toMatchObject({ start: 2 * Q, end: 4 * Q });
    expect(pianoRegionBounds(absolute, { ...timebase, tempoChanges: [{ id: "slow", start_beat: 2 * Q, start_sample: 48_000, bpm: 60, curve: "constant" }] })).toMatchObject({ start: 2 * Q, end: 3 * Q });
  });
  it("collects MIDI selections across tracks in arrangement order", () => {
    const a = clip("a", 0); const b = clip("b", Q);
    const audio: ClipDetail = { ...a, clip_id: "audio", content: { type: "audio", value: {
      media_id: "m", source_start: 0, source_len: 48_000, stretch: { type: "none" } } } };
    expect(selectedPianoRegions([{ name: "Piano", clips: [a, audio] }, { name: "Bass", clips: [b] }], new Set(["b", "a", "audio", "missing"])).map(region => region.clip.clip_id)).toEqual(["a", "b"]);
  });
  it("resolves overlapping regions by active note, other note, active space, then arrangement order", () => {
    const regions = [clip("a", 0), clip("b", Q)].map(clip => ({ clip, trackName: clip.clip_id, ...pianoRegionBounds(clip, timebase) }));
    expect(pianoRegionAtPoint(regions, "b", 2 * Q, () => true)?.clip.clip_id).toBe("b");
    expect(pianoRegionAtPoint(regions, "b", 2 * Q, region => region.clip.clip_id === "a")?.clip.clip_id).toBe("a");
    expect(pianoRegionAtPoint(regions, "b", 2 * Q, () => false)?.clip.clip_id).toBe("b");
    expect(pianoRegionAtPoint(regions, "missing", 2 * Q, () => false)?.clip.clip_id).toBe("a");
    expect(pianoRegionAtPoint(regions, "b", 6 * Q, () => true)).toBeUndefined();
  });
  it("shows both regions at song ticks, with boundaries and inactive dimming", async () => {
    const s = await setup();
    expect(s.host.querySelectorAll(".piano-region-boundary")).toHaveLength(2);
    expect(s.host.querySelector<HTMLElement>(".grid-note:not(.piano-inactive-note)")!.style.left).toBe("300px");
    expect(s.host.querySelector<HTMLElement>(".piano-inactive-note")!.style.left).toBe("900px");
    expect(s.host.querySelector<HTMLElement>(".piano-inactive-note")!.style.opacity).toBe("0.35");
    await s.cleanup();
  });
  it("starts a drag in an inactive region and edits its owning clip using source ticks", async () => {
    const s = await setup();
    await s.mouse("mousedown", 904); await s.mouse("mousemove", 1054); await s.mouse("mouseup", 1054);
    expect(s.apply).toHaveBeenCalledWith(expect.objectContaining({ commands: [expect.objectContaining({ kind: "move_notes",
      payload: { clip: "b", from: [expect.objectContaining({ start: 3 * Q })], start: 4 * Q } })] }));
    await s.cleanup();
  });
  it("draws into the owning region and ignores gaps", async () => {
    const s = await setup();
    await s.mouse("mousedown", 1100, 25); await s.mouse("mouseup", 1100, 25);
    expect(s.apply.mock.calls[0]?.[0].commands[0]).toMatchObject({ kind: "add_notes", payload: { clip: "b", notes: [expect.objectContaining({ start: 3 * Q + Math.round(200 / 150 * Q) })] } });
    s.apply.mockClear();
    await s.mouse("mousedown", 100, 25); await s.mouse("mouseup", 100, 25);
    expect(s.apply).not.toHaveBeenCalled();
    await s.cleanup();
  });
  it("clamps resize to the owning region end", async () => {
    const s = await setup();
    await s.mouse("mousedown", 1048); await s.mouse("mousemove", 2000); await s.mouse("mouseup", 2000);
    expect(s.apply.mock.calls[0]?.[0].commands[0]).toMatchObject({ kind: "resize_notes", payload: { clip: "b", len: 4 * Q } });
    await s.cleanup();
  });
  it("deletes only the active region's source note after switching", async () => {
    const s = await setup(); await s.mouse("mousedown", 904); await s.mouse("mouseup", 904);
    expect(s.host.querySelectorAll(".grid-note.selected")).toHaveLength(1);
    await act(async () => s.host.querySelector(".piano-roll-container")!.dispatchEvent(new KeyboardEvent("keydown", { key: "Delete", bubbles: true })));
    expect(s.apply.mock.calls[0]?.[0].commands[0]).toMatchObject({ kind: "delete_notes", payload: { clip: "b", notes: [expect.objectContaining({ start: 3 * Q })] } });
    await s.cleanup();
  });
  it("shows the active track's pitch bend range when switching regions", async () => {
    const s = await setup();
    const select = s.host.querySelector<HTMLSelectElement>('select[aria-label="Lane type"]')!;
    await act(async () => { select.value = "pitch_bend"; select.dispatchEvent(new Event("change", { bubbles: true })); });
    expect(s.host.querySelector(".piano-pitch-axis")?.textContent).toContain("+2 st");
    await s.mouse("mousedown", 904); await s.mouse("mouseup", 904);
    expect(s.host.querySelector(".piano-pitch-axis")?.textContent).toContain("+12 st");
    await s.cleanup();
  });
  it("auditions the active region's track without changing arrangement selection", async () => {
    const s = await setup(); await s.mouse("mousedown", 904); await s.mouse("mouseup", 904);
    await act(async () => s.host.querySelector<HTMLElement>('.keyboard-key[data-key="127"]')!.dispatchEvent(new MouseEvent("mousedown", { bubbles: true, button: 0 })));
    expect(s.audition).toHaveBeenCalledWith(127, undefined, "b");
    expect(s.host.querySelectorAll(".piano-region-boundary")).toHaveLength(2);
    await s.cleanup();
  });
  it("maps absolute velocity stems back to the active source and retains values on rejection", async () => {
    const s = await setup(); await s.mouse("mousedown", 904); await s.mouse("mouseup", 904);
    s.apply.mockReturnValue(false);
    const lane = s.host.querySelector<HTMLElement>(".velocity-timeline-wrapper")!;
    Object.defineProperty(lane, "getBoundingClientRect", { value: () => ({ left: 0, top: 0, height: 100 }) });
    for (const [type, y] of [["mousedown", 40], ["mousemove", 30], ["mouseup", 30]] as const) {
      await act(async () => lane.dispatchEvent(new MouseEvent(type, { bubbles: true, button: 0, clientX: 900, clientY: y })));
    }
    expect(s.apply.mock.calls[0]?.[0].commands[0]).toMatchObject({ kind: "set_note_velocity", payload: { clip: "b", from: [expect.objectContaining({ start: 3 * Q, velocity: 96 })], velocity: 109 } });
    expect(s.host.querySelector(".piano-expression-lane-heading output")?.textContent).toBe("96");
    await s.cleanup();
  });
  it("positions controller events at song ticks and emits source ticks", async () => {
    const s = await setup(); await s.mouse("mousedown", 904); await s.mouse("mouseup", 904);
    const lane = s.host.querySelector<HTMLElement>(".cc-timeline-wrapper")!;
    await act(async () => lane.dispatchEvent(new MouseEvent("dblclick", { bubbles: true, button: 0, clientX: 1050, clientY: 26 })));
    expect(s.apply.mock.calls[0]?.[0].commands[0]).toMatchObject({ kind: "add_midi_events", payload: { clip: "b", events: [expect.objectContaining({ at: 4 * Q })] } });
    s.apply.mockClear();
    await act(async () => lane.dispatchEvent(new MouseEvent("dblclick", { bubbles: true, button: 0, clientX: 100, clientY: 26 })));
    expect(s.apply).not.toHaveBeenCalled();
    await s.cleanup();
  });
  it("refreshes all regions from authoritative snapshots and restored JSON", async () => {
    const s = await setup();
    const moved = clip("b", 6 * Q, 3 * Q);
    if (moved.content.type === "midi") moved.content.value.notes[0].start += Q;
    await s.render(0, true, [s.regions[0], { ...s.regions[1], clip: moved }]);
    expect(s.host.querySelector<HTMLElement>(".piano-inactive-note")!.style.left).toBe("1050px");
    await s.render(0, true, s.regions);
    expect(s.host.querySelector<HTMLElement>(".piano-inactive-note")!.style.left).toBe("900px");
    const restored: typeof s.regions = JSON.parse(JSON.stringify(s.regions));
    await s.render(0, true, restored);
    expect(s.host.querySelector<HTMLElement>(".piano-inactive-note")!.style.left).toBe("900px");
    await s.cleanup();
  });
  it("keeps the absolute playhead and follows beyond a region boundary", async () => {
    const s = await setup();
    const scroller = s.host.querySelector<HTMLElement>(".piano-roll-workspace")!;
    Object.defineProperty(scroller, "clientWidth", { configurable: true, value: 500 });
    await s.render(7 * 24_000);
    expect(s.host.querySelector<HTMLElement>(".playhead-line")!.style.transform).toBe("translateX(1050px)");
    expect(scroller.scrollLeft).toBeGreaterThan(600);
    await s.cleanup();
  });
  it("preserves clip-relative coordinates for single selection", async () => {
    const s = await setup(); await s.render(0, false);
    expect(s.host.querySelectorAll(".piano-region-boundary")).toHaveLength(0);
    expect(s.host.querySelector<HTMLElement>(".piano-roll-workspace")!.scrollLeft).toBe(0);
    await s.render(3 * 24_000, false);
    expect(s.host.querySelector<HTMLElement>(".grid-note")!.style.left).toBe("0px");
    expect(s.host.querySelector<HTMLElement>(".playhead-line")!.style.transform).toBe("translateX(150px)");
    await s.cleanup();
  });
});
