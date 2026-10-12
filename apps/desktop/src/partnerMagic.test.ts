// @vitest-environment jsdom

import { act, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { advanceMagicBaseline, cancelMagicPlaybackSound, cancelMagicSound, changedClipIds, createMagicStagger, isMagicCommitReady, isPartnerMagicAudioBusy, magicRunId, partnerMagicSignal, selectMagicChimeNotes, usePartnerMagic } from "./partnerMagic";
import type { DesktopState, HistoryEntry } from "./types";

// @ts-expect-error React act test environment flag
globalThis.IS_REACT_ACT_ENVIRONMENT = true;

function entry(overrides: Partial<HistoryEntry> = {}): HistoryEntry {
  return {
    history_entry_id: 2,
    actor: { type: "ai", session_id: "session-1" },
    label: "AI note edit",
    timestamp: 1,
    diff_summary: { change_count: 1, affected_entities: 1, destructive_effects: 0, operations: ["set"] },
    diff: { changes: [{
      target: { type: "clip", id: "midi-1" }, operation: "set",
      before: { type: "notes", value: [{ start: 0, len: 100, key: 60, velocity: 90 }] },
      after: { type: "notes", value: [
        { start: 0, len: 100, key: 60, velocity: 90 },
        { start: 100, len: 100, key: 64, velocity: 96 },
      ] }, quantize_error_samples: null,
    }], impact: { affected_entities: 1, destructive_effects: 0 } },
    source: "ai",
    action_id: "partner.write_notes",
    undo_label: "Undo AI note edit",
    undo_group: { id: "run-1", label: "AI edit" },
    base_snapshot_id: "1",
    resulting_snapshot_id: "2",
    ...overrides,
  };
}

function project(history: HistoryEntry[], revision = 2, effectIds: string[] = [], notes: Array<{ start: number; len: number; key: number; velocity: number; channel?: number }> = [
  { start: 0, len: 100, key: 60, velocity: 90 },
  { start: 100, len: 100, key: 64, velocity: 96 },
]): DesktopState {
  return {
    project_path: "/test/project.float",
    revision,
    history,
    tracks: [{ track_id: "track-1", effects: effectIds.map((id) => ({ id })), clips: [{ clip_id: "midi-1", content: { type: "midi", value: { notes } } }] }],
  } as unknown as DesktopState;
}

const baseline = { projectPath: "/test/project.float", revision: 1, historyCursor: 1, snapshotId: "1" };

describe("Partner edit magic", () => {
  it("animates only notes added by the AI diff and marks the changed region", () => {
    expect(changedClipIds(entry(), project([]))).toEqual({
      clipIds: ["midi-1"], trackIds: [], midiClipIds: ["midi-1"], midiNoteIds: { "midi-1": ["100-100-64-96-0:0"] },
    });
  });

  it("scopes run IDs to the project so each CommandBus restart stays distinct", () => {
    const ai = entry();
    expect(magicRunId("/a.float", ai)).not.toBe(magicRunId("/b.float", ai));
    expect(magicRunId("/a.float", ai)).toBe("/a.float::run-1:2");
    const ungrouped = { ...ai, undo_group: null };
    expect(magicRunId("/a.float", { ...ungrouped, timestamp: 1 })).not.toBe(magicRunId("/a.float", { ...ungrouped, timestamp: 2 }));
  });

  it("accumulates every MIDI note addition when one AI batch changes the same clip repeatedly", () => {
    const original = { start: 0, len: 100, key: 60, velocity: 90 };
    const firstAddition = { start: 100, len: 100, key: 64, velocity: 96 };
    const secondAddition = { start: 200, len: 100, key: 67, velocity: 88 };
    const batchEntry = entry({ diff: { ...entry().diff, changes: [
      {
        target: { type: "clip", id: "midi-1" }, operation: "set",
        before: { type: "notes", value: [original] },
        after: { type: "notes", value: [original, firstAddition] }, quantize_error_samples: null,
      },
      {
        target: { type: "clip", id: "midi-1" }, operation: "set",
        before: { type: "notes", value: [original, firstAddition] },
        after: { type: "notes", value: [original, firstAddition, secondAddition] }, quantize_error_samples: null,
      },
    ] } });
    const signal = partnerMagicSignal(project([batchEntry], 2, [], [original, firstAddition, secondAddition]), baseline);

    expect(signal?.midiNoteIds).toEqual({
      "midi-1": ["100-100-64-96-0:0", "200-100-67-88-0:0"],
    });
    expect(selectMagicChimeNotes(signal!, false)).toEqual(signal?.midiNoteIds["midi-1"]);
  });

  it("skips initial state, normal edits, and undo/redo snapshots", () => {
    const ai = entry();
    expect(partnerMagicSignal(project([ai], 1), baseline)).toBeNull();
    expect(partnerMagicSignal(project([entry({ actor: { type: "user" }, source: "ui" })]), baseline)).toBeNull();
    expect(partnerMagicSignal(project([entry({ action_id: "undo" })]), baseline)).toBeNull();
    expect(partnerMagicSignal(project([entry({ action_id: "partner.redo" })]), baseline)).toBeNull();
  });

  it("collects a contiguous burst of AI commits from one projected revision", () => {
    const first = entry();
    const second = entry({ history_entry_id: 3, base_snapshot_id: "2", resulting_snapshot_id: "3" });
    expect(partnerMagicSignal(project([first, second], 3), baseline)?.runId).toBe("/test/project.float::run-1:3");
  });

  it("drops earlier AI edits when a coalesced projection ends in user or Undo history", () => {
    const ai = entry({ history_entry_id: 2, base_snapshot_id: "1", resulting_snapshot_id: "2" });
    const userEdit = entry({
      history_entry_id: 3,
      actor: { type: "user" },
      source: "ui",
      action_id: "command.set_clip_gain",
      base_snapshot_id: "2",
      resulting_snapshot_id: "3",
    });
    const undo = entry({
      ...userEdit,
      action_id: "history.undo",
      base_snapshot_id: "2",
      resulting_snapshot_id: "3",
    });

    expect(partnerMagicSignal(project([ai, userEdit], 3), baseline)).toBeNull();
    expect(partnerMagicSignal(project([ai, undo], 3), baseline)).toBeNull();
  });

  it("does not infer an AI arrival from a resync that omitted intervening non-AI history", () => {
    const userEdit = entry({
      history_entry_id: 4,
      actor: { type: "user" },
      source: "ui",
      action_id: "command.set_clip_gain",
      base_snapshot_id: "3",
      resulting_snapshot_id: "4",
    });
    expect(partnerMagicSignal(project([userEdit], 4), baseline)).toBeNull();
  });

  it("rejects a stale AI history tail when Undo advanced the projected revision", () => {
    const earlierAi = entry({
      history_entry_id: 2,
      base_snapshot_id: "1",
      resulting_snapshot_id: "2",
    });
    expect(partnerMagicSignal(project([earlierAi], 2), baseline)?.runId).toBe("/test/project.float::run-1:2");
    // The newest AI group was undone before projection, leaving this older tail
    // while the live revision has advanced past its resulting snapshot.
    expect(partnerMagicSignal(project([earlierAi], 4), baseline)).toBeNull();
  });

  it("confirms coalesced note additions against the final projected MIDI state", () => {
    const original = { start: 0, len: 100, key: 60, velocity: 90 };
    const added = { start: 100, len: 100, key: 64, velocity: 96 };
    const edited = { ...added, key: 67 };
    const first = entry({
      history_entry_id: 2, base_snapshot_id: "1", resulting_snapshot_id: "2",
      diff: { ...entry().diff, changes: [{
        target: { type: "clip", id: "midi-1" }, operation: "set",
        before: { type: "notes", value: [original] }, after: { type: "notes", value: [original, added] }, quantize_error_samples: null,
      }] },
    });
    const later = (id: number, before: unknown[], after: unknown[]) => entry({
      history_entry_id: id, base_snapshot_id: String(id - 1), resulting_snapshot_id: String(id),
      diff: { ...entry().diff, changes: [{
        target: { type: "clip", id: "midi-1" }, operation: "set",
        before: { type: "notes", value: before }, after: { type: "notes", value: after }, quantize_error_samples: null,
      }] },
    });
    const addThenEdit = later(3, [original, added], [original, edited]);
    const addThenDelete = later(3, [original, added], [original]);
    const editAndAdd = later(3, [original, added], [original, edited, { start: 300, len: 100, key: 69, velocity: 88 }]);
    const addAgain = later(3, [original, added], [original, added, { start: 300, len: 100, key: 69, velocity: 88 }]);
    const burstSignal = (second: HistoryEntry, finalNotes: typeof original[]) =>
      partnerMagicSignal(project([first, second], 3, [], finalNotes), baseline);

    expect(burstSignal(addThenEdit, [original, edited])?.midiNoteIds).toEqual({});
    expect(selectMagicChimeNotes(burstSignal(addThenEdit, [original, edited])!, false)).toEqual([]);
    expect(burstSignal(addThenDelete, [original])?.midiNoteIds).toEqual({});
    expect(selectMagicChimeNotes(burstSignal(addThenDelete, [original])!, false)).toEqual([]);
    expect(burstSignal(editAndAdd, [original, edited, { start: 300, len: 100, key: 69, velocity: 88 }])?.midiNoteIds).toEqual({});
    expect(selectMagicChimeNotes(burstSignal(editAndAdd, [original, edited, { start: 300, len: 100, key: 69, velocity: 88 }])!, false)).toEqual([]);

    const stillPresent = burstSignal(addAgain, [original, added, { start: 300, len: 100, key: 69, velocity: 88 }]);
    expect(stillPresent?.midiNoteIds).toEqual({ "midi-1": ["100-100-64-96-0:0", "300-100-69-88-0:0"] });
    expect(selectMagicChimeNotes(stillPresent!, false)).toEqual(["100-100-64-96-0:0", "300-100-69-88-0:0"]);
  });

  it("accepts a contiguous fresh AI burst when the projected history view omitted its prefix", () => {
    const tail = Array.from({ length: 10 }, (_, index) => {
      const id = index + 8;
      return entry({
        history_entry_id: id,
        base_snapshot_id: String(id - 1),
        resulting_snapshot_id: String(id),
      });
    });
    expect(partnerMagicSignal(project(tail, 17), baseline)?.runId).toBe("/test/project.float::run-1:17");
    const brokenTail = tail.map((item, index) => index === 4 ? { ...item, history_entry_id: item.history_entry_id + 1 } : item);
    expect(partnerMagicSignal(project(brokenTail, 17), baseline)).toBeNull();
  });

  it("rejects history gaps between the projected baseline and the first new entry", () => {
    const gap = entry({ base_snapshot_id: "0", resulting_snapshot_id: "2" });
    expect(partnerMagicSignal(project([gap]), baseline)).toBeNull();
    const connected = entry();
    expect(partnerMagicSignal(project([connected]), baseline)?.runId).toBe("/test/project.float::run-1:2");
  });

  it("does not treat an edit to any note field as an addition, including mixed edit plus add", () => {
    const note = { start: 120, len: 240, key: 60, velocity: 90, channel: 0 };
    const changes = [
      { ...note, start: 121 },
      { ...note, len: 241 },
      { ...note, key: 61 },
      { ...note, velocity: 91 },
      { ...note, channel: 1 },
    ];
    for (const changed of changes) {
      const modified = entry({ diff: { ...entry().diff, changes: [{
        target: { type: "clip", id: "midi-1" }, operation: "set",
        before: { type: "notes", value: [note] }, after: { type: "notes", value: [changed] }, quantize_error_samples: null,
      }] } });
      expect(changedClipIds(modified, project([])).clipIds).toEqual(["midi-1"]);
      expect(changedClipIds(modified, project([])).midiNoteIds).toEqual({});
    }
    const mixed = entry({ diff: { ...entry().diff, changes: [{
      target: { type: "clip", id: "midi-1" }, operation: "set",
      before: { type: "notes", value: [note] },
      after: { type: "notes", value: [{ ...note, velocity: 91 }, { start: 500, len: 240, key: 67, velocity: 90, channel: 0 }] },
      quantize_error_samples: null,
    }] } });
    expect(changedClipIds(mixed, project([])).midiNoteIds).toEqual({});
  });

  it("rebases to the current revision after Undo and Redo without lowering the history cursor", () => {
    const originalAI = entry({ history_entry_id: 2, base_snapshot_id: "1", resulting_snapshot_id: "2" });
    const seed = entry({ history_entry_id: 1, actor: { type: "user" }, source: "ui", base_snapshot_id: "0", resulting_snapshot_id: "1" });
    const afterAI = advanceMagicBaseline(project([seed, originalAI], 2), baseline);
    const undoState = project([seed], 3);
    expect(partnerMagicSignal(undoState, afterAI)).toBeNull();
    const afterUndo = advanceMagicBaseline(undoState, afterAI);
    expect(afterUndo.historyCursor).toBe(2);
    expect(afterUndo.snapshotId).toBe("3");
    const aiAfterUndo = entry({ history_entry_id: 3, base_snapshot_id: "3", resulting_snapshot_id: "4" });
    expect(partnerMagicSignal(project([seed, aiAfterUndo], 4), afterUndo)?.runId).toBe("/test/project.float::run-1:3");

    const redoState = project([seed, originalAI], 5);
    expect(partnerMagicSignal(redoState, afterAI)).toBeNull();
    const afterRedo = advanceMagicBaseline(redoState, afterAI);
    expect(afterRedo.historyCursor).toBe(2);
    expect(afterRedo.snapshotId).toBe("5");
    const aiAfterRedo = entry({ history_entry_id: 3, base_snapshot_id: "5", resulting_snapshot_id: "6" });
    expect(partnerMagicSignal(project([seed, originalAI, aiAfterRedo], 6), afterRedo)?.runId).toBe("/test/project.float::run-1:3");
  });

  it("emits track-target magic for AI mix edits without generating chime notes", () => {
    const mix = entry({ diff: { ...entry().diff, changes: [{
      target: { type: "track", id: "track-1" }, operation: "set",
      before: { type: "track_mix", value: { gain_db: 0, pan: 0 } },
      after: { type: "track_mix", value: { gain_db: -3, pan: 0 } }, quantize_error_samples: null,
    }] } });
    const signal = partnerMagicSignal(project([mix]), baseline);
    expect(signal?.trackIds).toEqual(["track-1"]);
    expect(signal?.clipIds).toEqual([]);
    expect(signal?.midiNoteIds).toEqual({});
    expect(selectMagicChimeNotes(signal!, false)).toEqual([]);
  });

  it("maps added-effect and effect-parameter diffs to the owning track", () => {
    const add = entry({ diff: { ...entry().diff, changes: [{
      target: { type: "effect", id: "effect-uuid" }, operation: "add", before: null,
      after: { type: "effect", value: { id: "effect-uuid", enabled: true } }, quantize_error_samples: null,
    }] } });
    const params = entry({ diff: { ...entry().diff, changes: [{
      target: { type: "effect", id: "effect-uuid" }, operation: "set",
      before: { type: "effect_param", value: 0.2 }, after: { type: "effect_param", value: 0.7 }, quantize_error_samples: null,
    }] } });
    expect(changedClipIds(add, project([], 1, ["effect-uuid"])).trackIds).toEqual(["track-1"]);
    expect(partnerMagicSignal(project([params], 2, ["effect-uuid"]), baseline)?.trackIds).toEqual(["track-1"]);
    expect(partnerMagicSignal(project([entry({ ...add, actor: { type: "user" }, source: "ui" })]), baseline)).toBeNull();
  });

  it("maps send-route edits to the source track of the route", () => {
    const route = { source: "track-1", destination: "bus-1", gain: -6, enabled: true, pre_fader: false, source_output: null, destination_input: null };
    const upsert = entry({ diff: { ...entry().diff, changes: [{
      target: { type: "project" }, operation: "set",
      before: null, after: { type: "send_route", value: route }, quantize_error_samples: null,
    }] } });
    const remove = entry({ diff: { ...entry().diff, changes: [{
      target: { type: "project" }, operation: "delete",
      before: { type: "send_route", value: route }, after: null, quantize_error_samples: null,
    }] } });
    expect(changedClipIds(upsert, project([])).trackIds).toEqual(["track-1"]);
    expect(partnerMagicSignal(project([upsert]), baseline)?.trackIds).toEqual(["track-1"]);
    expect(partnerMagicSignal(project([remove]), baseline)?.trackIds).toEqual(["track-1"]);
  });

  it("ignores project-target diffs that carry no send route or source track", () => {
    const loop = entry({ diff: { ...entry().diff, changes: [{
      target: { type: "project" }, operation: "set",
      before: { type: "loop_region", value: null }, after: { type: "loop_region", value: null }, quantize_error_samples: null,
    }] } });
    expect(changedClipIds(loop, project([])).trackIds).toEqual([]);
    expect(partnerMagicSignal(project([loop]), baseline)).toBeNull();
  });

  it("finds notes inside a full clip payload created by an AI commit", () => {
    const added = entry({
      diff: { changes: [{
        target: { type: "clip", id: "midi-1" }, operation: "add", before: null,
        after: { type: "clip", value: { track: "track-1", clip: { content: { type: "midi", value: { notes: [
          { start: 200, len: 90, key: 67, velocity: 88 },
        ] } } } } }, quantize_error_samples: null,
      }], impact: { affected_entities: 1, destructive_effects: 0 } },
    });
    expect(changedClipIds(added, project([])).midiNoteIds).toEqual({ "midi-1": ["200-90-67-88-0:0"] });
  });

  it("gates stale revisions and caps staggered items", () => {
    const signal = { runId: "r:2", revision: 2, clipIds: [], trackIds: [], midiClipIds: [], midiNoteIds: {}, emittedAtMs: Date.now() };
    expect(isMagicCommitReady(signal, 1, null)).toBe(false);
    expect(isMagicCommitReady(signal, 3, null)).toBe(false);
    expect(createMagicStagger(Array.from({ length: 20 }, (_, index) => String(index))).size).toBe(12);
    expect(createMagicStagger(["one"], true).size).toBe(0);
  });

  it("plays sparse chimes only for fresh MIDI note additions and mutes while playback is busy", () => {
    const signal = {
      runId: "r:2", revision: 2, clipIds: ["midi-1"], trackIds: [], midiClipIds: ["midi-1"],
      midiNoteIds: { "midi-1": Array.from({ length: 12 }, (_, index) => `0-100-${60 + index}-96-0:0`) }, emittedAtMs: Date.now(),
    };
    expect(selectMagicChimeNotes(signal, false)).toHaveLength(8);
    expect(selectMagicChimeNotes(signal, true)).toEqual([]);
    expect(isPartnerMagicAudioBusy(false, true)).toBe(true);
    expect(selectMagicChimeNotes(signal, isPartnerMagicAudioBusy(false, true))).toEqual([]);
    expect(isPartnerMagicAudioBusy(false, false)).toBe(false);
    expect(selectMagicChimeNotes({ ...signal, midiNoteIds: {} }, false)).toEqual([]);
  });

  it("stops scheduled and active chimes for playback without suspending the audio context", () => {
    const cleared: number[] = [];
    let stopped = 0;
    const timers = [1, 2];
    const oscillators = new Set([{ stop: () => { stopped += 1; }, disconnect: () => undefined }]);
    cancelMagicPlaybackSound(timers, oscillators, (timer) => cleared.push(timer));
    expect(cleared).toEqual([1, 2]);
    expect(timers).toEqual([]);
    expect(stopped).toBe(1);
    expect(oscillators.size).toBe(0);
  });

  it("cancels scheduled and active chimes and suspends audio when playback becomes busy", () => {
    const cleared: number[] = [];
    let stopped = 0;
    let disconnected = 0;
    let suspended = 0;
    const timers = [10, 20, 30];
    const oscillators = new Set([{ stop: () => { stopped += 1; }, disconnect: () => { disconnected += 1; } }]);
    cancelMagicSound(timers, oscillators, { state: "running", suspend: async () => { suspended += 1; } }, (timer) => cleared.push(timer));
    expect(cleared).toEqual([10, 20, 30]);
    expect(timers).toEqual([]);
    expect(stopped).toBe(1);
    expect(disconnected).toBe(1);
    expect(oscillators.size).toBe(0);
    expect(suspended).toBe(1);
  });
});

function fakeAudioContext() {
  const noop = () => undefined;
  const param = { setValueAtTime: noop, exponentialRampToValueAtTime: noop };
  const node = { connect: noop, disconnect: noop };
  const context = {
    state: "running" as string,
    currentTime: 0,
    destination: {},
    created: 0,
    suspend: vi.fn(async () => { context.state = "suspended"; }),
    close: vi.fn(async () => undefined),
    createOscillator: () => {
      context.created += 1;
      return { ...node, type: "sine", frequency: param, start: noop, stop: noop, addEventListener: noop };
    },
    createGain: () => ({ ...node, gain: param }),
  };
  return context;
}

describe("usePartnerMagic audio gates", () => {
  let container: HTMLDivElement;
  let root: Root;
  let context: ReturnType<typeof fakeAudioContext>;
  let reduceMotion = false;
  let hidden = false;

  function Probe({ state }: { state: DesktopState }) {
    usePartnerMagic(state, false);
    return null;
  }
  const render = (state: DesktopState) => act(async () => { root.render(createElement(Probe, { state })); });
  const press = () => act(async () => { document.dispatchEvent(new Event("pointerdown")); });
  const visibility = () => act(async () => { document.dispatchEvent(new Event("visibilitychange")); });
  const settle = () => act(async () => { await new Promise((resolve) => setTimeout(resolve, 20)); });
  const otherProject = (state: DesktopState): DesktopState => ({ ...state, project_path: "/other/project.float" });

  beforeEach(() => {
    container = document.createElement("div");
    document.body.appendChild(container);
    root = createRoot(container);
    reduceMotion = false;
    hidden = false;
    Object.defineProperty(document, "hidden", { configurable: true, get: () => hidden });
    window.matchMedia = ((query: string) => ({ matches: reduceMotion && query.includes("reduce") })) as unknown as typeof window.matchMedia;
    context = fakeAudioContext();
    window.AudioContext = function MockAudioContext() { return context; } as unknown as typeof AudioContext;
  });

  afterEach(() => {
    act(() => root.unmount());
    container.remove();
    Reflect.deleteProperty(window, "AudioContext");
    Reflect.deleteProperty(window, "matchMedia");
  });

  it("still chimes an AI commit when the OS asks for reduced motion and the sound toggle is on", async () => {
    reduceMotion = true;
    await render(project([], 1));
    await press();
    await render(project([entry()], 2));
    await settle();
    expect(context.created).toBe(1);
  });

  it("keeps the context running while hidden so the next AI chime still plays after returning", async () => {
    await render(project([], 1));
    await press();
    hidden = true;
    await visibility();
    expect(context.suspend).not.toHaveBeenCalled();
    expect(context.state).toBe("running");
    hidden = false;
    await visibility();
    await render(project([entry()], 2));
    await settle();
    expect(context.created).toBe(1);
  });

  it("chimes the first AI commit of a project switched without remounting", async () => {
    await render(project([], 1));
    await press();
    await render(project([entry()], 2));
    await settle();
    expect(context.created).toBe(1);

    await render(otherProject(project([], 1)));
    await render(otherProject(project([entry()], 2)));
    await settle();
    expect(context.created).toBe(2);
    expect(context.suspend).not.toHaveBeenCalled();
  });
});
