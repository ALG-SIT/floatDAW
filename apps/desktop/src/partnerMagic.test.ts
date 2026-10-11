import { describe, expect, it } from "vitest";
import { cancelMagicSound, changedClipIds, createMagicStagger, isMagicCommitReady, partnerMagicSignal, selectMagicChimeNotes } from "./partnerMagic";
import type { DesktopState, HistoryEntry } from "./types";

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
    base_snapshot_id: "snapshot-1",
    resulting_snapshot_id: "snapshot-2",
    ...overrides,
  };
}

function project(history: HistoryEntry[], revision = 2, effectIds: string[] = []): DesktopState {
  return {
    project_path: "/test/project.float",
    revision,
    history,
    tracks: [{ track_id: "track-1", effects: effectIds.map((id) => ({ id })), clips: [{ clip_id: "midi-1", content: { type: "midi" } }] }],
  } as unknown as DesktopState;
}

const baseline = { projectPath: "/test/project.float", revision: 1, historyCursor: 1, snapshotId: "snapshot-1" };

describe("Partner edit magic", () => {
  it("animates only notes added by the AI diff and marks the changed region", () => {
    expect(changedClipIds(entry(), project([]))).toEqual({
      clipIds: ["midi-1"], trackIds: [], midiClipIds: ["midi-1"], midiNoteIds: { "midi-1": ["100-100-64-96-0:0"] },
    });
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
    const second = entry({ history_entry_id: 3, base_snapshot_id: "snapshot-2", resulting_snapshot_id: "snapshot-3" });
    expect(partnerMagicSignal(project([first, second], 3), baseline)?.runId).toBe("run-1:3");
  });

  it("accepts a contiguous fresh AI burst when the projected history view omitted its prefix", () => {
    const tail = Array.from({ length: 10 }, (_, index) => {
      const id = index + 8;
      return entry({
        history_entry_id: id,
        base_snapshot_id: `snapshot-${id - 1}`,
        resulting_snapshot_id: `snapshot-${id}`,
      });
    });
    expect(partnerMagicSignal(project(tail, 17), baseline)?.runId).toBe("run-1:17");
    const brokenTail = tail.map((item, index) => index === 4 ? { ...item, history_entry_id: item.history_entry_id + 1 } : item);
    expect(partnerMagicSignal(project(brokenTail, 17), baseline)).toBeNull();
  });

  it("rejects history gaps between the projected baseline and the first new entry", () => {
    const gap = entry({ base_snapshot_id: "older-snapshot", resulting_snapshot_id: "snapshot-2" });
    expect(partnerMagicSignal(project([gap]), baseline)).toBeNull();
    const connected = entry();
    expect(partnerMagicSignal(project([connected]), baseline)?.runId).toBe("run-1:2");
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

  it("plays sparse chimes only for fresh MIDI note additions and mutes while transport is busy", () => {
    const signal = {
      runId: "r:2", revision: 2, clipIds: ["midi-1"], trackIds: [], midiClipIds: ["midi-1"],
      midiNoteIds: { "midi-1": Array.from({ length: 12 }, (_, index) => `0-100-${60 + index}-96-0:0`) }, emittedAtMs: Date.now(),
    };
    expect(selectMagicChimeNotes(signal, false)).toHaveLength(8);
    expect(selectMagicChimeNotes(signal, true)).toEqual([]);
    expect(selectMagicChimeNotes({ ...signal, midiNoteIds: {} }, false)).toEqual([]);
  });

  it("cancels scheduled and active chimes and suspends audio on mute or transport start", () => {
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
