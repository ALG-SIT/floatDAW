import { barPositionToTick, clipEndTick, clipStartTick, beatTickToSample, sampleToBeatTick,
  tickToBarPosition, TICKS_PER_QUARTER, type Viewport } from "../../renderer";
import type { ClipDetail, DrumEditorTrack } from "../../types";

const STEP = TICKS_PER_QUARTER / 4;

/** Two bars starting at the current bar. Only actual, unmuted note onsets light cells. */
export function drumPattern(track: DrumEditorTrack, sampleRate: number, position: number, keys: readonly number[]) {
  const vp: Viewport = { startSample: 0, endSample: 1, widthPx: 1, heightPx: 1, trackCount: 1,
    laneHeightPx: 1, dpr: 1, sampleRate, tempoBpm: track.tempo_changes[0]?.bpm ?? 120,
    tempoChanges: track.tempo_changes, meterSegments: track.meter_segments };
  const tick = sampleToBeatTick(position, vp);
  const bar = Math.floor(tickToBarPosition(tick, vp.meterSegments));
  const start = barPositionToTick(bar, vp.meterSegments);
  const middle = barPositionToTick(bar + 1, vp.meterSegments);
  const end = barPositionToTick(bar + 2, vp.meterSegments);
  const firstColumns = Math.ceil((middle - start) / STEP);
  const step = (at: number) => at < middle ? Math.floor((at - start) / STEP) : firstColumns + Math.floor((at - middle) / STEP);
  const hits = keys.map(() => new Set<number>());
  let target: { id: string; start: number; current: boolean } | undefined;
  for (const source of track.clips) {
    if (source.muted || source.content.type !== "midi") continue;
    const clip: ClipDetail = { ...source, clip_id: source.id, fades: { fade_in: null, fade_out: null }, gain_db: 0 };
    const from = clipStartTick(clip, vp);
    const to = clipEndTick(clip, vp);
    if (from >= end || to <= start) continue;
    const { notes, local_start, local_len } = source.content.value;
    let visible = false;
    for (const note of notes) {
      const pad = keys.indexOf(note.key);
      const at = from + note.start - local_start;
      if (pad < 0 || !note.velocity || note.start < local_start || note.start >= local_start + local_len || at < start || at >= Math.min(end, to)) continue;
      hits[pad].add(step(at));
      visible = true;
    }
    if (visible) {
      const current = from <= tick && tick < to;
      if (!target || (current && !target.current) || (current === target.current && from < target.start)) target = { id: source.id, start: from, current };
    }
  }
  if (!target) return null;
  let section = "";
  let sectionStart = -1;
  for (const marker of track.markers) {
    const at = marker.position.type === "absolute" ? marker.position.start : beatTickToSample(marker.position.start, vp);
    if (at <= position && at > sectionStart) { section = marker.name; sectionStart = at; }
  }
  return { bar, section, clipId: target.id, columns: firstColumns + Math.ceil((end - middle) / STEP), playStep: step(tick),
    rows: hits.flatMap((steps, pad) => steps.size ? [{ pad, hits: [...steps].sort((a, b) => a - b) }] : []) };
}
