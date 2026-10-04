import {
  clipEndSample,
  clipLengthSamples,
  clipStartSample,
  clipStartTick,
  durationFromSamples,
  placementAtSample,
  type Viewport,
} from "./renderer";
import type { ClipDetail, ClipPlacement, TrackDetail } from "./types";

export type SnapMode =
  | "off"
  | "bar"
  | "beat"
  | "1/2"
  | "1/4"
  | "1/8"
  | "1/16"
  | "1/32"
  | "1/2t"
  | "1/4t"
  | "1/8t"
  | "1/16t"
  | "auto";

/** Every snap mode, in menu order; used to validate persisted preferences. */
export const SNAP_MODES: readonly SnapMode[] = ["off", "bar", "beat", "1/2", "1/4", "1/8", "1/16", "1/32", "1/2t", "1/4t", "1/8t", "1/16t", "auto"];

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
  if (mode === "beat" || mode === "1/4") return beat;
  if (mode === "1/2") return beat * 2;
  if (mode === "1/8") return beat / 2;
  if (mode === "1/16") return beat / 4;
  if (mode === "1/32") return beat / 8;
  if (mode === "1/2t") return (beat * 4) / 3;
  if (mode === "1/4t") return (beat * 2) / 3;
  if (mode === "1/8t") return beat / 3;
  if (mode === "1/16t") return beat / 6;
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

/**
 * Converts a timeline sample position into `clip`'s own placement timebase.
 * Musical clips store canonical ticks, so the raw sample count must never be
 * written into `placement.start` directly.
 */
export function placementAt(sample: number, clip: ClipDetail, vp: Viewport): ClipPlacement {
  return placementAtSample(sample, clip, vp);
}

export function projectEndSample(tracks: TrackDetail[], vp: Viewport): number {
  return tracks.reduce(
    (end, track) => track.clips.reduce(
      (trackEnd, clip) => Math.max(trackEnd, clipEndSample(clip, vp)),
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

import type { Command } from "./types";

export function resolveOverlaps(
  tracks: TrackDetail[],
  movedClips: ClipDetail[],
  vp: Viewport,
): Command[] {
  const commands: Command[] = [];
  const movedIds = new Set(movedClips.map((c) => c.clip_id));

  for (const track of tracks) {
    const activeClips = track.clips.filter((c) => movedIds.has(c.clip_id));
    if (activeClips.length === 0) continue;

    let existingIntervals = track.clips
      .filter((c) => !movedIds.has(c.clip_id))
      .map((c) => ({
        id: c.clip_id,
        start: clipStartSample(c, vp),
        end: clipEndSample(c, vp),
        type: c.placement.type,
        clip: c,
      }));

    for (const active of activeClips) {
      const activeStart = clipStartSample(active, vp);
      const activeEnd = clipEndSample(active, vp);
      const nextIntervals: typeof existingIntervals = [];

      for (const existing of existingIntervals) {
        if (existing.end <= activeStart || existing.start >= activeEnd) {
          nextIntervals.push(existing);
          continue;
        }

        if (activeStart <= existing.start && activeEnd >= existing.end) {
          commands.push({
            kind: "delete_clip",
            payload: { clip: existing.id },
          });
          continue;
        }

        if (existing.start < activeStart && existing.end > activeStart && existing.end <= activeEnd) {
          const newLen = activeStart - existing.start;
          commands.push({
            kind: "trim_clip",
            payload: {
              clip: existing.id,
              edge: "end",
              new_length: durationFromSamples(
                newLen,
                existing.start,
                existing.clip,
                vp,
                clipStartTick(existing.clip, vp),
              ),
            },
          });
          nextIntervals.push({
            ...existing,
            end: activeStart,
          });
          continue;
        }

        if (existing.start >= activeStart && existing.start < activeEnd && existing.end > activeEnd) {
          const newLen = existing.end - activeEnd;
          commands.push({
            kind: "trim_clip",
            payload: {
              clip: existing.id,
              edge: "start",
              new_length: durationFromSamples(newLen, activeEnd, existing.clip, vp),
            },
          });
          nextIntervals.push({
            ...existing,
            start: activeEnd,
          });
          continue;
        }

        if (existing.start < activeStart && existing.end > activeEnd) {
          const leftLen = activeStart - existing.start;
          const rightLen = existing.end - activeEnd;
          const rightClipId = crypto.randomUUID();

          commands.push({
            kind: "split_clip",
            payload: {
              clip: existing.id,
              right_clip: rightClipId,
              at: durationFromSamples(
                leftLen,
                existing.start,
                existing.clip,
                vp,
                clipStartTick(existing.clip, vp),
              ),
            },
          });

          commands.push({
            kind: "trim_clip",
            payload: {
              clip: rightClipId,
              edge: "start",
              new_length: durationFromSamples(rightLen, activeEnd, existing.clip, vp),
            },
          });

          nextIntervals.push({
            ...existing,
            end: activeStart,
          });
          nextIntervals.push({
            id: rightClipId,
            start: activeEnd,
            end: existing.end,
            type: existing.type,
            clip: existing.clip,
          });
        }
      }
      existingIntervals = nextIntervals;
    }
  }

  return commands;
}

export function createCrossfadeCommands(
  leftClip: ClipDetail,
  rightClip: ClipDetail,
  sampleRate: number,
  vp: Viewport,
): Command[] {
  const leftEnd = clipEndSample(leftClip, vp);
  const rightStart = clipStartSample(rightClip, vp);

  let fadeLen: number;
  if (leftEnd > rightStart) {
    fadeLen = leftEnd - rightStart;
  } else {
    fadeLen = Math.round(0.01 * sampleRate);
  }

  // float-core's `duration_fits_extent` rejects a fade whose DurationValue
  // domain differs from the clip's extent domain, so each fade is expressed in
  // its own clip's units rather than always in samples.
  const leftFadeSamples = Math.min(fadeLen, clipLengthSamples(leftClip, vp));
  const rightFadeSamples = Math.min(fadeLen, clipLengthSamples(rightClip, vp));
  const leftFadeLen = durationFromSamples(
    leftFadeSamples,
    leftEnd - leftFadeSamples,
    leftClip,
    vp,
  );
  const rightFadeLen = durationFromSamples(
    rightFadeSamples,
    rightStart,
    rightClip,
    vp,
    clipStartTick(rightClip, vp),
  );

  return [
    {
      kind: "set_fade",
      payload: {
        clip: leftClip.clip_id,
        edge: "end",
        fade: {
          len: leftFadeLen,
          curve: "equal_power",
        },
      },
    },
    {
      kind: "set_fade",
      payload: {
        clip: rightClip.clip_id,
        edge: "start",
        fade: {
          len: rightFadeLen,
          curve: "equal_power",
        },
      },
    },
  ];
}
