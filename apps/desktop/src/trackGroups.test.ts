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
  it("projects many groups without repeatedly scanning tracks and members", () => {
    let reads = 0;
    const counted = <T>(items: T[]): T[] => new Proxy(items, {
      get(target, key, receiver) {
        if (typeof key === "string" && /^(0|[1-9]\d*)$/.test(key)) reads++;
        return Reflect.get(target, key, receiver);
      },
    });
    const groups = Array.from({ length: 32 }, (_, g) => ({
      bus: `bus-${g}`,
      members: counted(Array.from({ length: 8 }, (_, m) => `member-${g}-${7 - m}`)),
      collapsed: g % 3 === 0,
    }));
    const members = groups.flatMap((_, g) => Array.from({ length: 8 }, (_, m) => track(`member-${g}-${m}`)));
    const input = counted([...members, track("other"), ...groups.map(g => track(g.bus, "bus"))]);
    const expected = groups.flatMap((g, index) => [g.bus, ...(g.collapsed ? [] : Array.from({ length: 8 }, (_, m) => `member-${index}-${m}`))]);
    expected.push("other");
    expect(visibleGroupTracks(input, groups).map(t => t.track_id)).toEqual(expected);
    // Count indexed input reads, not elapsed time: a linear projection has a
    // bounded number of passes over tracks and membership entries.
    expect(reads).toBeLessThan(20 * (input.length + members.length));
  });
  it("only groups a selected set of at least two ungrouped normal tracks", () => {
    expect(canCreateTrackGroup(tracks, [], new Set(["a", "b"]), "a")).toBe(true);
    expect(canCreateTrackGroup(tracks, [group], new Set(["a", "b"]), "a")).toBe(false);
    expect(canCreateTrackGroup(tracks, [], new Set(["a", "bus"]), "a")).toBe(false);
    expect(canCreateTrackGroup(tracks, [], new Set(["a"]), "a")).toBe(false);
    expect(canCreateTrackGroup(tracks, [], new Set(["a", "b"]), "other")).toBe(false);
  });
});
