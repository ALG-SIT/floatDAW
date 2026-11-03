import type { TrackDetail, TrackGroup } from "./types";

/** Project group rows ahead of their members without changing persisted track order. */
export function visibleGroupTracks(tracks: TrackDetail[], groups: TrackGroup[]): TrackDetail[] {
  const byId = new Map(tracks.map(track => [track.track_id, track]));
  const groupByMember = new Map<string, TrackGroup>();
  for (const group of groups) for (const id of group.members) {
    if (!groupByMember.has(id)) groupByMember.set(id, group);
  }
  const groupByBus = new Map(groups.map(group => [group.bus, group]));
  const orderedMembers = new Map<TrackGroup, TrackDetail[]>();
  for (const track of tracks) {
    const group = groupByMember.get(track.track_id);
    if (group) {
      const members = orderedMembers.get(group) ?? [];
      members.push(track);
      orderedMembers.set(group, members);
    }
  }
  const expanded = new Set<TrackGroup>();
  const emitted = new Set<string>();
  const result: TrackDetail[] = [];
  const emit = (track: TrackDetail) => {
    if (emitted.has(track.track_id)) return;
    emitted.add(track.track_id);
    result.push(track);
  };
  for (const track of tracks) {
    const group = groupByMember.get(track.track_id) ?? groupByBus.get(track.track_id);
    if (!group) { emit(track); continue; }
    const bus = byId.get(group.bus);
    if (bus) emit(bus);
    if (!group.collapsed && !expanded.has(group)) {
      expanded.add(group);
      for (const item of orderedMembers.get(group) ?? []) emit(item);
    }
  }
  return result;
}

export function canCreateTrackGroup(tracks: TrackDetail[], groups: TrackGroup[], selected: ReadonlySet<string>, clicked: string): boolean {
  const chosen = tracks.filter(track => selected.has(track.track_id));
  return selected.has(clicked) && chosen.length >= 2 && chosen.length === selected.size
    && chosen.every(track => (track.kind === "audio" || track.kind === "midi") && !groups.some(group => group.members.includes(track.track_id)));
}
