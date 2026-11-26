import { clipEndSample, clipStartSample, type Viewport } from "./renderer";
import type { ClipDetail } from "./types";

export interface GroupPreviewRegion {
  start: number;
  end: number;
  clips: ClipDetail[];
}

/** Project member clips into connected sample ranges without changing their timing or IDs. */
export function groupPreviewRegions(clips: readonly ClipDetail[], timebase: Viewport): GroupPreviewRegion[] {
  const ranges = clips.map(clip => ({ clip, start: clipStartSample(clip, timebase), end: clipEndSample(clip, timebase) }))
    .filter(({ start, end }) => end > start).sort((a, b) => a.start - b.start);
  const regions: GroupPreviewRegion[] = [];
  for (const { clip, start, end } of ranges) {
    const previous = regions.at(-1);
    if (previous && start <= previous.end) {
      previous.end = Math.max(previous.end, end);
      previous.clips.push(clip);
    } else {
      regions.push({ start, end, clips: [clip] });
    }
  }
  return regions;
}
