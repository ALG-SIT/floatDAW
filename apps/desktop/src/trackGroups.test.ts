import { describe, expect, it } from "vitest";
import { canCreateTrackGroup, visibleGroupTracks } from "./trackGroups";
import type { TrackDetail } from "./types";

const track = (track_id: string, kind: TrackDetail["kind"] = "audio"): TrackDetail => ({
  track_id, kind, name: track_id, gain_db: 0, pan: 0, mute: false, solo: false,
  effects: [], plugin_health: [], automation: [], clips: [],
});
const tracks = [track("a"), track("other"), track("b", "midi"), track("bus", "bus")];
const group = { bus: "bus", members: ["a", "b"], collapsed: false };

describe("track groups", () => {
  it("places the bus and members together and hides members when collapsed", () => {
    expect(visibleGroupTracks(tracks, [group]).map(t => t.track_id)).toEqual(["bus", "a", "b", "other"]);
    expect(visibleGroupTracks(tracks, [{ ...group, collapsed: true }]).map(t => t.track_id)).toEqual(["bus", "other"]);
  });
  it("reflects the project order when members are reordered", () => {
    expect(visibleGroupTracks([tracks[2]!, tracks[0]!, tracks[1]!, tracks[3]!], [group]).map(t => t.track_id)).toEqual(["bus", "b", "a", "other"]);
  });
  it("only groups a selected set of at least two ungrouped normal tracks", () => {
    expect(canCreateTrackGroup(tracks, [], new Set(["a", "b"]), "a")).toBe(true);
    expect(canCreateTrackGroup(tracks, [group], new Set(["a", "b"]), "a")).toBe(false);
    expect(canCreateTrackGroup(tracks, [], new Set(["a", "bus"]), "a")).toBe(false);
    expect(canCreateTrackGroup(tracks, [], new Set(["a"]), "a")).toBe(false);
    expect(canCreateTrackGroup(tracks, [], new Set(["a", "b"]), "other")).toBe(false);
  });
});
