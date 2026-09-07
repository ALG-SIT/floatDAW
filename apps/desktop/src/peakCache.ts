import type { PeakData } from "./renderer";

export interface PeakRequest { clipId: string; mediaId: string; startFrame: number; endFrame: number; bins: number }

export function needsPeakRequest(cache: ReadonlyMap<string, PeakData>, request: PeakRequest): boolean {
  const cached = cache.get(request.clipId);
  return !cached || cached.mediaId !== request.mediaId || cached.startFrame !== request.startFrame || cached.endFrame !== request.endFrame
    || cached.bins < request.bins;
}

export function garbageCollectPeakCache(
  cache: Map<string, PeakData>,
  pending: Map<string, string>,
  liveClipIds: ReadonlySet<string>,
): string[] {
  const removed: string[] = [];
  for (const clipId of cache.keys()) {
    if (!liveClipIds.has(clipId)) {
      cache.delete(clipId);
      removed.push(clipId);
    }
  }
  for (const clipId of pending.keys()) if (!liveClipIds.has(clipId)) pending.delete(clipId);
  return removed;
}
