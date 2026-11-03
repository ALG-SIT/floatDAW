import {
  clipEndSample,
  clipLengthSamples,
  clipStartSample,
  clipStartTick,
  clipEndTick,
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

/** Builds one atomic batch for every track with at least two selected MIDI clips. */
export function createMidiJoinCommands(items: LocatedClip[], vp: Viewport, newId: () => string = () => crypto.randomUUID()): Command[] | null {
  if (items.some(({ clip }) => clip.content.type !== "midi" || clip.placement.type !== "musical" || clip.extent.type !== "musical" || clip.muted || clip.reversed || clip.gain_db !== 0 || clip.fades.fade_in || clip.fades.fade_out)) return null;
  const groups = new Map<string, LocatedClip[]>();
  for (const item of items) {
    const group = groups.get(item.track.track_id);
    if (group) group.push(item);
    else groups.set(item.track.track_id, [item]);
  }
  const commands: Command[] = [];
  for (const [track, group] of groups) {
    if (group.length < 2) continue;
    // AddClip appends; any selected event would move behind events in later
    // unselected clips. Reject that potential ordering change conservatively:
    // only the engine has the canonical tempo-to-sample conversion.
    const selected = new Set(group.map(({ clip }) => clip.clip_id));
    let selectedEventsSeen = false;
    // A stable note sort can also retain clip traversal order for equal
    // (start sample, key, end sample). With no canonical tempo map here,
    // overlapping tick intervals of the same key may quantize to that tie.
    // Disjoint intervals cannot tie unless at least one note quantizes to zero
    // length, in which case the engine discards it.
    const selectedNoteBounds = new Map<number, { start: number; end: number }>();
    for (const clip of group[0].track.clips) {
      if (clip.content.type !== "midi") continue;
      const isSelected = selected.has(clip.clip_id);
      if (clip.content.value.events?.length) {
        if (isSelected) selectedEventsSeen = true;
        else if (selectedEventsSeen) return null;
      }
      for (const note of clip.content.value.notes) {
        if (note.velocity === 0 || note.len === 0) continue;
        const start = clip.placement.type === "musical" ? clip.placement.start - clip.content.value.local_start + note.start : NaN;
        const end = start + note.len;
        const valid = Number.isSafeInteger(start) && Number.isSafeInteger(end) && start >= 0 && end > start;
        const bounds = { start: valid ? start : -Infinity, end: valid ? end : Infinity };
        const previous = selectedNoteBounds.get(note.key);
        if (isSelected) {
          if (previous) {
            previous.start = Math.min(previous.start, bounds.start);
            previous.end = Math.max(previous.end, bounds.end);
          } else selectedNoteBounds.set(note.key, bounds);
        } else if (previous && bounds.start < previous.end && previous.start < bounds.end) return null;
      }
    }
    // Match engine traversal when events share a timestamp, without scanning
    // the clip array on every comparison. Preserve indexOf's first match.
    const indices = new Map<TrackDetail, Map<ClipDetail, number>>();
    for (const { track } of group) {
      if (indices.has(track)) continue;
      const positions = new Map<ClipDetail, number>();
      track.clips.forEach((clip, index) => {
        if (!positions.has(clip)) positions.set(clip, index);
      });
      indices.set(track, positions);
    }
    group.sort((a, b) => (indices.get(a.track)?.get(a.clip) ?? -1) - (indices.get(b.track)?.get(b.clip) ?? -1));
    let start = Infinity;
    let end = -Infinity;
    for (const { clip } of group) {
      start = Math.min(start, clipStartTick(clip, vp));
      end = Math.max(end, clipEndTick(clip, vp));
    }
    const notes: import("./types").MidiNote[] = [];
    const events: import("./types").MidiEvent[] = [];
    for (const { clip } of group) {
      if (clip.content.type !== "midi") return null;
      const value = clip.content.value;
      const clipStart = clipStartTick(clip, vp);
      const offset = clipStart - start - value.local_start;
      // The engine compiles all stored notes and events, including those outside
      // the visible extent. Preserve their absolute timeline positions exactly.
      for (const note of value.notes) notes.push({ ...note, start: note.start + offset });
      for (const event of value.events ?? []) events.push({ ...event, at: event.at + offset });
    }
    // MIDI local coordinates cannot be negative. Shift the content origin while
    // retaining the visible region placement and every compiled event time.
    let localStart = 0;
    for (const note of notes) localStart = Math.max(localStart, -note.start);
    for (const event of events) localStart = Math.max(localStart, -event.at);
    for (const note of notes) note.start += localStart;
    for (const event of events) event.at += localStart;
    for (const { clip } of group) commands.push({ kind: "delete_clip", payload: { clip: clip.clip_id } });
    const joinedId = newId();
    commands.push({ kind: "add_clip", payload: { track, clip: joinedId, placement: { type: "musical", start }, extent: { type: "musical", len: end - start }, content: { type: "midi", value: { notes, events, local_start: localStart, local_len: end - start } } } });
    const earliest = group.reduce((a, b) => clipStartTick(a.clip, vp) <= clipStartTick(b.clip, vp) ? a : b);
    if (earliest.clip.color) commands.push({ kind: "set_clip_color", payload: { clip_id: joinedId, color: earliest.clip.color } });
  }
  return commands.length ? commands : null;
}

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
