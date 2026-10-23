import { describe, expect, it } from "vitest";
import { selectTrack, pruneTrackSelection, bulkTrackTargets, makeBulkTrackToggle, makeBulkPluginInsert } from "./trackSelection";
import type { TrackDetail } from "./types";
const track = (id: string, kind: TrackDetail["kind"] = "audio"): TrackDetail => ({ track_id: id, kind, name: id, mute: false, solo: false, gain_db: 0, pan: 0, effects: [], plugin_health: [], automation: [], clips: [] });
const empty = { ids: new Set<string>(), active: null, anchor: null };
const plain = { shiftKey: false, metaKey: false, ctrlKey: false };
describe("track selection and atomic bulk edits", () => {
  it("ranges in the clicked surface order and retains an anchor across repeated Shift clicks", () => {
    const order = ["c", "a", "b", "master"];
    const first = selectTrack(empty, "a", plain, order);
    const range = selectTrack(first, "master", { ...plain, shiftKey: true }, order);
    expect([...range.ids]).toEqual(["a", "b", "master"]);
    expect(range.active).toBe("master");
    expect([...selectTrack(range, "b", { ...plain, shiftKey: true }, order).ids]).toEqual(["a", "b"]);
  });
  it("toggles with either platform modifier, keeping focus independent of membership", () => {
    const one = selectTrack(empty, "a", plain, ["a", "b"]);
    const two = selectTrack(one, "b", { ...plain, ctrlKey: true }, ["a", "b"]);
    const off = selectTrack(two, "b", { ...plain, metaKey: true }, ["a", "b"]);
    expect([...off.ids]).toEqual(["a"]);
    expect(off.active).toBe("b");
    expect(bulkTrackTargets([track("a"), track("b")], off.ids, "b").map(t => t.track_id)).toEqual(["b"]);
  });
  it("prunes deleted IDs, focus and anchor", () => {
    expect(pruneTrackSelection({ ids: new Set(["a", "gone"]), active: "gone", anchor: "gone" }, ["a"])).toEqual({ ids: new Set(["a"]), active: "a", anchor: null });
  });
  it("sets every selected mute/solo to the clicked track's inverse in one batch", () => {
    const a = track("a"), b = { ...track("b"), mute: true, solo: true };
    for (const type of ["mute", "solo"] as const) {
      const batch = makeBulkTrackToggle([a, b, track("c")], new Set(["a", "b"]), b, type, "Toggle");
      expect(batch.commands.map(c => c.payload)).toEqual([
        { track: "a", value: { type, value: false } }, { track: "b", value: { type, value: false } },
      ]);
    }
  });
  it("inserts independent instances in one batch, filtering incompatible MIDI effect targets", () => {
    const tracks = [track("a", "midi"), track("b", "midi"), track("c")];
    let id = 0;
    const batch = makeBulkPluginInsert(tracks, new Set(["a", "b", "c"]), "a", { id: "vst3:fx", role: "midi_effect" }, "Insert", () => `uuid-${++id}`);
    expect(batch.commands).toEqual(["a", "b"].map((track, index) => ({ kind: "insert_effect", payload: { track, instance: `uuid-${index + 1}`, plugin_id: "vst3:fx", at: 0 } })));
    expect(() => makeBulkPluginInsert(tracks, new Set(["a", "b"]), "a", { id: "vst3:instrument", role: "instrument" }, "Insert")).toThrow();
  });
});
