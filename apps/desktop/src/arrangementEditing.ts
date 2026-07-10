import type { ClipDetail, ClipPlacement, TrackDetail } from "./types";

export type SnapMode = "off" | "bar" | "beat" | "auto";

export interface LocatedClip {
  clip: ClipDetail;
  track: TrackDetail;
  trackIndex: number;
}

export function samplesPerBeat(sampleRate: number, tempoBpm: number): number {
  return Math.max(1, (sampleRate * 60) / tempoBpm);
}

export function snapIntervalSamples(
  mode: SnapMode,
  samplesPerPixel: number,
  sampleRate: number,
  tempoBpm: number,
): number | null {
  if (mode === "off") return null;
  const beat = samplesPerBeat(sampleRate, tempoBpm);
  if (mode === "bar") return beat * 4;
  if (mode === "beat") return beat;
  const beatPixels = beat / samplesPerPixel;
  if (beatPixels >= 96) return beat / 4;
  if (beatPixels >= 24) return beat;
  return beat * 4;
}

export function snapSample(sample: number, interval: number | null): number {
  if (interval === null) return Math.max(0, Math.round(sample));
  return Math.max(0, Math.round(sample / interval) * Math.round(interval));
}

export function locateClips(tracks: TrackDetail[]): Map<string, LocatedClip> {
  const result = new Map<string, LocatedClip>();
  tracks.forEach((track, trackIndex) => {
    track.clips.forEach((clip) => result.set(clip.clip_id, { clip, track, trackIndex }));
  });
  return result;
}

export function compatibleTrack(track: TrackDetail, clip: ClipDetail): boolean {
  return track.kind === clip.content.type;
}

export function placementAt(sample: number, clip: ClipDetail): ClipPlacement {
  return { type: clip.placement.type, start: Math.max(0, Math.round(sample)) };
}

export function projectEndSample(tracks: TrackDetail[]): number {
  return tracks.reduce(
    (end, track) => track.clips.reduce(
      (trackEnd, clip) => Math.max(trackEnd, clip.placement.start + clip.extent.len),
      end,
    ),
    0,
  );
}

/** Keeps copied clips' relative spacing while aligning the earliest one to `atSample`. */
export function pasteStartSamples(starts: number[], atSample: number): number[] {
  if (starts.length === 0) return [];
  const earliest = Math.min(...starts);
  return starts.map((start) => Math.max(0, atSample + start - earliest));
}
