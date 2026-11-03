import type { ClipDetail, TrackDetail } from "./types";
import { sampleToBeatTick, clipEndSample } from "./renderer";

type Timebase = Parameters<typeof sampleToBeatTick>[1];
export interface PianoRegion { clip: ClipDetail; trackName: string; pitchBendRange?: number }

/** Keeps arrangement order across tracks and excludes non-MIDI selections. */
export function selectedPianoRegions(tracks: (Pick<TrackDetail, "name" | "clips"> & Partial<Pick<TrackDetail, "pitch_bend_range">>)[], selected: ReadonlySet<string>): PianoRegion[] {
  return tracks.flatMap(track => track.clips
    .filter(clip => selected.has(clip.clip_id) && clip.content.type === "midi")
    .map(clip => ({ clip, trackName: track.name, pitchBendRange: track.pitch_bend_range ?? 2 })));
}

/** Song bounds and source offset share the renderer's tempo-map conversion. */
export function pianoRegionBounds(clip: ClipDetail, timebase: Timebase) {
  const start = clip.placement.type === "musical" ? clip.placement.start : sampleToBeatTick(clip.placement.start, timebase);
  const end = clip.extent.type === "musical" ? start + clip.extent.len
    : sampleToBeatTick(clipEndSample(clip, timebase), timebase);
  const sourceStart = clip.content.type === "midi" ? clip.content.value.local_start : 0;
  return { start, end, sourceOffset: sourceStart - start };
}

/** Active notes win overlaps; otherwise a note hit wins over empty region space. */
export function pianoRegionAtPoint<T extends PianoRegion & { start: number; end: number; sourceOffset: number }>(
  regions: T[], activeId: string, songTick: number, hitsNote: (region: T) => boolean,
): T | undefined {
  const contains = (region: T) => songTick >= region.start && songTick < region.end;
  return regions.find(region => region.clip.clip_id === activeId && contains(region) && hitsNote(region))
    ?? regions.find(region => contains(region) && hitsNote(region))
    ?? regions.find(region => region.clip.clip_id === activeId && contains(region))
    ?? regions.find(contains);
}
